//! Pipelines kept between the renderers built on one device. The start builds
//! three (the boot screen's, the title artwork's, the world's) and a resource
//! reload or a graphics option builds another; each compiled every shader
//! module and pipeline again, though most come out identical (the boot and
//! title renderers' entirely, the world's entity pipelines). On a driver that
//! compiles slowly (a cold shader cache, llvmpipe, a weak CPU) that was seconds
//! of the main thread before the title showed.
//!
//! An object is kept under its descriptor's `Debug` text: wgpu prints the
//! labels, sources, constants, formats and states, and the handles a descriptor
//! names (shader modules, layouts) by their ids, so a descriptor that names a
//! kept handle matches only the same handle. Kept objects stay alive, so their
//! ids are never reused while they are keys.
use std::{
    collections::HashMap,
    sync::{Mutex, PoisonError},
};

/// One map of kept objects with the generation each was last asked for in.
struct Kept<T> {
    map: Mutex<HashMap<String, (T, u32)>>,
}
impl<T> Default for Kept<T> {
    fn default() -> Self {
        Self {
            map: Mutex::new(HashMap::new()),
        }
    }
}
impl<T: Clone> Kept<T> {
    /// The object kept under `key`, else `make`'s, kept. The lock is not
    /// held while `make` compiles.
    fn get(&self, key: String, generation: u32, make: impl FnOnce() -> T) -> T {
        if let Some((object, used)) = self
            .map
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(&key)
        {
            *used = generation;
            return object.clone();
        }
        let object = make();
        self.map
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key, (object.clone(), generation));
        object
    }
    fn keep_only(&self, generation: u32) {
        self.map
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|_, (_, used)| *used == generation);
    }
    fn len(&self) -> usize {
        self.map
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}

/// The shader modules, layouts and pipelines of the device's renderers.
#[derive(Default)]
pub struct Reuse {
    generation: std::sync::atomic::AtomicU32,
    shaders: Kept<wgpu::ShaderModule>,
    bind_group_layouts: Kept<wgpu::BindGroupLayout>,
    pipeline_layouts: Kept<wgpu::PipelineLayout>,
    render: Kept<wgpu::RenderPipeline>,
}

impl Reuse {
    /// A renderer starts building: what it asks for is kept, the rest is let
    /// go by [`Reuse::finish`].
    pub fn begin(&self) -> u32 {
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .wrapping_add(1)
    }
    /// The renderer of `generation` is built: objects only older renderers
    /// used are dropped here (the renderers still alive hold their own).
    pub fn finish(&self, generation: u32) {
        self.shaders.keep_only(generation);
        self.bind_group_layouts.keep_only(generation);
        self.pipeline_layouts.keep_only(generation);
        self.render.keep_only(generation);
    }
    /// How many objects are kept.
    pub fn len(&self) -> usize {
        self.shaders.len()
            + self.bind_group_layouts.len()
            + self.pipeline_layouts.len()
            + self.render.len()
    }
    pub(super) fn current(&self) -> u32 {
        self.generation.load(std::sync::atomic::Ordering::Relaxed)
    }
    /// `device`'s `create_*` calls through this cache.
    pub fn on<'a>(&'a self, device: &'a wgpu::Device) -> On<'a> {
        On {
            reuse: self,
            device,
            generation: self.current(),
        }
    }
}

/// A device whose shader modules, layouts and render pipelines come from a
/// [`Reuse`] when one with the same descriptor is kept.
pub struct On<'a> {
    reuse: &'a Reuse,
    device: &'a wgpu::Device,
    generation: u32,
}
impl On<'_> {
    pub fn create_shader_module(
        &self,
        descriptor: wgpu::ShaderModuleDescriptor<'_>,
    ) -> wgpu::ShaderModule {
        let key = format!("{descriptor:?}");
        self.reuse.shaders.get(key, self.generation, || {
            self.device.create_shader_module(descriptor)
        })
    }
    pub fn create_bind_group_layout(
        &self,
        descriptor: &wgpu::BindGroupLayoutDescriptor<'_>,
    ) -> wgpu::BindGroupLayout {
        let key = format!("{descriptor:?}");
        self.reuse.bind_group_layouts.get(key, self.generation, || {
            self.device.create_bind_group_layout(descriptor)
        })
    }
    pub fn create_pipeline_layout(
        &self,
        descriptor: &wgpu::PipelineLayoutDescriptor<'_>,
    ) -> wgpu::PipelineLayout {
        let key = format!("{descriptor:?}");
        self.reuse.pipeline_layouts.get(key, self.generation, || {
            self.device.create_pipeline_layout(descriptor)
        })
    }
    pub fn create_render_pipeline(
        &self,
        descriptor: &wgpu::RenderPipelineDescriptor<'_>,
    ) -> wgpu::RenderPipeline {
        let key = format!("{descriptor:?}");
        self.reuse.render.get(key, self.generation, || {
            self.device.create_render_pipeline(descriptor)
        })
    }
}

/// Whether `device`'s pipelines may be built side by side. GL compiles on the one context
/// wgpu locks, and panics after a second of waiting for it: there they are built in turn, as
/// on the web, which can't spawn threads.
pub(crate) fn side_by_side(device: &wgpu::Device) -> bool {
    !cfg!(target_arch = "wasm32") && device.adapter_info().backend != wgpu::Backend::Gl
}

/// Maximum concurrent threads (caller + helper `horizon-worker-pipeline` threads) used to
/// compile pipelines across nested [`together!`] / [`each`] batches. Bounding this prevents
/// spawning 20+ 8 MiB-stack threads that starve `resource-loader` and contend inside the DX12
/// driver on consoles.
const MAX_PIPELINE_WORKERS: usize = 4;

/// Active `horizon-worker-pipeline` helper threads across the process.
static ACTIVE_HELPERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

struct HelperGuard;

impl Drop for HelperGuard {
    fn drop(&mut self) {
        ACTIVE_HELPERS.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

fn acquire_helper_slot() -> Option<HelperGuard> {
    let max_helpers = MAX_PIPELINE_WORKERS.saturating_sub(1);
    let mut current = ACTIVE_HELPERS.load(std::sync::atomic::Ordering::Relaxed);
    while current < max_helpers {
        match ACTIVE_HELPERS.compare_exchange_weak(
            current,
            current + 1,
            std::sync::atomic::Ordering::AcqRel,
            std::sync::atomic::Ordering::Relaxed,
        ) {
            Ok(_) => return Some(HelperGuard),
            Err(actual) => current = actual,
        }
    }
    None
}

/// Runs `tasks` across up to `min(tasks.len(), MAX_PIPELINE_WORKERS)` threads via a shared work
/// queue. Nested calls take only remaining helper slots (or run inline on the caller thread),
/// guaranteeing bounded concurrency and zero deadlocks.
pub(crate) fn run_pool<'scope>(parallel: bool, tasks: Vec<Box<dyn FnOnce() + Send + 'scope>>) {
    run_pool_with_options(parallel, 8 << 20, MAX_PIPELINE_WORKERS, tasks);
}

/// Runs `tasks` across up to `min(tasks.len(), max_workers)` threads via a shared work queue,
/// using `stack_size` bytes per spawned `horizon-worker-pipeline` helper while respecting the
/// global `MAX_PIPELINE_WORKERS` helper quota.
pub(crate) fn run_pool_with_options<'scope>(
    parallel: bool,
    stack_size: usize,
    max_workers: usize,
    tasks: Vec<Box<dyn FnOnce() + Send + 'scope>>,
) {
    let count = tasks.len();
    if !parallel || count <= 1 || max_workers <= 1 {
        for task in tasks {
            task();
        }
        return;
    }
    let queue = Mutex::new(std::collections::VecDeque::from(tasks));
    let want_helpers = (count - 1).min(max_workers.saturating_sub(1));
    let mut slots = Vec::with_capacity(want_helpers);
    for _ in 0..want_helpers {
        let Some(guard) = acquire_helper_slot() else {
            break;
        };
        slots.push(guard);
    }
    let drain = |queue: &Mutex<std::collections::VecDeque<Box<dyn FnOnce() + Send + 'scope>>>| {
        loop {
            let next = queue
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_front();
            match next {
                Some(task) => task(),
                None => break,
            }
        }
    };
    if slots.is_empty() {
        drain(&queue);
        return;
    }
    std::thread::scope(|scope| {
        let queue_ref = &queue;
        let mut handles = Vec::with_capacity(slots.len());
        for guard in slots {
            if let Ok(handle) = std::thread::Builder::new()
                .name("horizon-worker-pipeline".into())
                // Drivers' shader compilers expect a main thread's stack.
                .stack_size(stack_size)
                .spawn_scoped(scope, move || {
                    let _guard = guard;
                    drain(queue_ref);
                })
            {
                handles.push(handle);
            }
        }
        drain(queue_ref);
        for handle in handles {
            if let Err(panic) = handle.join() {
                std::panic::resume_unwind(panic);
            }
        }
    });
}

/// `let` bindings that don't read each other, built across the bounded pipeline worker pool when
/// `parallel`: a driver compiles independent pipelines side by side, and the device takes calls
/// from any thread.
macro_rules! together {
    ($parallel:expr; $(let $name:ident = $make:expr;)+) => {
        let ($($name,)+) = {
            #[allow(non_camel_case_types)]
            struct __TogetherSlots<$($name),+> {
                $($name: std::sync::Mutex<Option<$name>>,)+
            }
            let __slots = __TogetherSlots {
                $($name: std::sync::Mutex::new(None),)+
            };
            {
                let __tasks: Vec<Box<dyn FnOnce() + Send + '_>> = vec![
                    $(Box::new(|| {
                        *__slots.$name
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some($make);
                    }) as Box<dyn FnOnce() + Send + '_>,)+
                ];
                $crate::gfx::reuse::run_pool($parallel, __tasks);
            }
            (
                $(__slots.$name
                    .into_inner()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .expect("pipeline task completed"),)+
            )
        };
    };
}
pub(crate) use together;

/// `make` of each of `items`, as [`together!`] builds its bindings.
pub(super) fn each<I: Copy + Send, T: Send, const N: usize>(
    parallel: bool,
    items: [I; N],
    make: impl Fn(I) -> T + Sync,
) -> [T; N] {
    let slots: [Mutex<Option<T>>; N] = std::array::from_fn(|_| Mutex::new(None));
    {
        let make = &make;
        let tasks: Vec<Box<dyn FnOnce() + Send + '_>> = items
            .into_iter()
            .zip(slots.iter())
            .map(|(item, slot)| {
                Box::new(move || {
                    *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(make(item));
                }) as Box<dyn FnOnce() + Send + '_>
            })
            .collect();
        run_pool(parallel, tasks);
    }
    slots.map(|slot| {
        slot.into_inner()
            .unwrap_or_else(PoisonError::into_inner)
            .expect("pipeline task completed")
    })
}

#[cfg(test)]
mod tests {
    use super::Kept;

    /// A key asked for again gets the kept object without making one; what
    /// the latest generation did not ask for is let go when it finishes.
    #[test]
    fn kept_objects_are_shared_until_a_build_stops_asking() {
        let kept = Kept::<u32>::default();
        let made = std::cell::Cell::new(0);
        let make = |value| {
            made.set(made.get() + 1);
            value
        };
        assert_eq!(kept.get("a".into(), 1, || make(10)), 10);
        assert_eq!(kept.get("b".into(), 1, || make(20)), 20);
        kept.keep_only(1);
        assert_eq!(kept.len(), 2);
        // The next build asks for "a" only.
        assert_eq!(kept.get("a".into(), 2, || make(11)), 10);
        kept.keep_only(2);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept.get("b".into(), 3, || make(21)), 21);
        assert_eq!(made.get(), 3);
        // The build of 4 is refused: the next one gets nothing that it made.
        assert_eq!(kept.get("c".into(), 4, || make(30)), 30);
        kept.keep_only(3);
        assert_eq!(kept.get("c".into(), 5, || make(31)), 31);
        assert_eq!(kept.get("b".into(), 5, || make(22)), 21);
    }
}
