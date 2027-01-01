//! Horizon: native Rust client for Minecraft Java Edition 26.3 gameplay.
#![forbid(unsafe_code)]

#![cfg_attr(all(target_abi = "uwp", not(debug_assertions)), windows_subsystem = "windows")]

/// Identifies this executable as the game for launcher imports. `main` reads it so the
/// linker keeps it; it carries neither an API version nor a per-build id.
static GAME_IDENTITY: [u8; horizon_mod_package::game_identity::MARK.len()] =
    horizon_mod_package::game_identity::MARK;

#[cfg(target_abi = "uwp")]
fn uwp_memory_reading() -> Option<horizon_threads::memory_budget::Reading> {
    use windows::System::MemoryManager;
    let limit = MemoryManager::AppMemoryUsageLimit().ok()?;
    let used = MemoryManager::AppMemoryUsage().ok()?;
    Some(horizon_threads::memory_budget::Reading {
        total: limit,
        available: limit.saturating_sub(used),
    })
}

#[cfg(target_abi = "uwp")]
fn uwp_bootstrap() {
    horizon_threads::memory_budget::set_provider(uwp_memory_reading);
    let _ = horizon_platform::pack_browser::register(&horizon_pack_browser::PROVIDER);
    if let Ok(folder) = windows::Storage::ApplicationData::Current().and_then(|d| d.LocalFolder())
        && let Ok(path) = folder.Path()
    {
        let local = std::path::PathBuf::from(path.to_string());
        let log_dir = local.join("logs");
        let _ = std::fs::create_dir_all(&log_dir);
        let _ = std::fs::create_dir_all(local.join("resources"));
        let _ = std::env::set_current_dir(&local);
        horizon_client::logging::set_game_home(local.clone());
        {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log_dir.join("uwp-boot.log"))
            {
                let args: Vec<String> = std::env::args_os()
                    .map(|a| a.to_string_lossy().into_owned())
                    .collect();
                let _ = writeln!(f, "uwp_bootstrap: local={} args={:?}", local.display(), args);
            }
        }
        let panic_log = log_dir.join("uwp-panic.log");
        std::panic::set_hook(Box::new(move |info| {
            use std::io::Write;
            let loc = info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_else(|| "<unknown>".to_owned());
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&panic_log)
            {
                let _ = writeln!(f, "PANIC at {loc}: {info}");
            }
        }));
    }
}

fn main() {
    #[cfg(target_abi = "uwp")]
    uwp_bootstrap();
    horizon_guest_stack::run_main(|| {
        std::hint::black_box(&GAME_IDENTITY);
        horizon_game::main();
    });
}
