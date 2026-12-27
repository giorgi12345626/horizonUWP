//! Options > Mods > Browse mods (docs/design/mod-hotload.md): reading the
//! registry's index and installing/uninstalling a mod run on a worker
//! (`horizon_client::mod_registry`); each frame takes what it finished into the
//! options screen's `mod_browser`. The window's game and the startup menu each
//! have one.
use super::Game;
use horizon_client::{
    lang,
    mod_browser::{Listing, ModBrowser, Status},
    mod_list::ModList,
    mod_registry::{self, Done, Removed},
};
use horizon_mod_package::index::Index;
use std::path::PathBuf;
use std::sync::{
    Arc,
    mpsc::{Receiver, TryRecvError, channel},
};

/// Resource pack selection change produced by installing or removing a Horizon
/// registry resource pack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PackChange {
    Added(String),
    Removed(String),
}

/// Outcome of polling [`Jobs`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct PollOutcome {
    pub(super) mods_changed: bool,
    pub(super) changed: bool,
    pub(super) pack_change: Option<PackChange>,
    pub(super) needs_restart: bool,
}

/// What the worker sends back: the index and its listings, an install's
/// outcome, or an uninstall's outcome with the refreshed listings.
enum Finished {
    Index(Result<(Arc<Index>, Vec<Listing>), String>),
    Installed(Result<Done, String>, Option<Arc<Index>>, Vec<Listing>),
    Removed(Result<Removed, String>, Option<Arc<Index>>, Vec<Listing>),
}

/// One job at a time, and the index read last.
#[derive(Default)]
pub(super) struct Jobs {
    running: Option<Receiver<Finished>>,
    index: Option<Arc<Index>>,
}

impl Jobs {
    /// Browse mods opened: the index, read again (on desktop, the copy the
    /// launcher verified; on Xbox UWP, refreshed and verified autonomously).
    pub(super) fn browse(&mut self, ui: &mut ModBrowser, home: PathBuf) {
        if self.running.is_some() {
            return;
        }
        if ui.status != Status::Ready {
            ui.status = Status::Loading;
        }
        let (send, receive) = channel();
        self.running = Some(receive);
        spawn("mod-browser-index", move || {
            let read =
                mod_registry::load_index(&home, mod_registry::location().as_deref()).map(|index| {
                    let listings = mod_registry::listings(&index, &home);
                    (Arc::new(index), listings)
                });
            let _ = send.send(Finished::Index(read));
        });
    }

    /// Install or update `id` (and its required non-native dependencies on UWP).
    pub(super) fn install(&mut self, ui: &mut ModBrowser, home: PathBuf, id: String) {
        let Some(index) = self.index.clone() else {
            return;
        };
        if self.running.is_some() {
            return;
        }
        ui.installing = Some(id.clone());
        ui.message = None;
        let (send, receive) = channel();
        self.running = Some(receive);
        spawn("mod-browser-install", move || {
            let (done, index) =
                mod_registry::install_current(index, &home, &id, &mod_registry::download);
            let listings = index
                .as_ref()
                .map_or_else(Vec::new, |index| mod_registry::listings(index, &home));
            let _ = send.send(Finished::Installed(done, index, listings));
        });
    }

    /// Uninstall an installed mod or resource pack `id`.
    pub(super) fn uninstall(&mut self, ui: &mut ModBrowser, home: PathBuf, id: String) {
        if self.running.is_some() {
            return;
        }
        let index = self.index.clone();
        ui.uninstalling = Some(id.clone());
        ui.message = None;
        let (send, receive) = channel();
        self.running = Some(receive);
        spawn("mod-browser-uninstall", move || {
            let (removed, index) = mod_registry::uninstall_current(index, &home, &id);
            let listings = index
                .as_ref()
                .map_or_else(Vec::new, |index| mod_registry::listings(index, &home));
            let _ = send.send(Finished::Removed(removed, index, listings));
        });
    }

    /// What the worker finished. An installed mod is turned on in `mods`; the
    /// caller saves the settings and refreshes mods/packs as indicated.
    /// Completion waits while a world owns its frozen registry set.
    pub(super) fn poll(
        &mut self,
        ui: &mut ModBrowser,
        mods: &mut ModList,
        in_world: bool,
    ) -> PollOutcome {
        if in_world {
            return PollOutcome::default();
        }
        let Some(running) = &self.running else {
            return PollOutcome::default();
        };
        let finished = match running.try_recv() {
            Ok(finished) => finished,
            Err(TryRecvError::Empty) => return PollOutcome::default(),
            Err(TryRecvError::Disconnected) => {
                self.running = None;
                let changed = ui.installing.is_some()
                    || ui.uninstalling.is_some()
                    || ui.status == Status::Loading;
                ui.installing = None;
                ui.uninstalling = None;
                if ui.status == Status::Loading {
                    ui.status = Status::Failed("the worker stopped".into());
                }
                return PollOutcome {
                    changed,
                    ..PollOutcome::default()
                };
            }
        };
        let before = (
            ui.status.clone(),
            ui.listings.clone(),
            ui.installing.clone(),
            ui.uninstalling.clone(),
            ui.message.clone(),
        );
        self.running = None;
        let mut outcome = PollOutcome::default();
        match finished {
            Finished::Index(Ok((index, listings))) => {
                self.index = Some(index);
                ui.listings = listings;
                ui.status = Status::Ready;
            }
            // The launcher may have withdrawn the index: what it listed goes.
            Finished::Index(Err(why)) => {
                log::warn!("Horizon: the mod registry wasn't read: {why}");
                self.index = None;
                ui.listings.clear();
                ui.status = Status::Failed(why);
            }
            Finished::Installed(done, index, listings) => {
                self.index = index;
                ui.installing = None;
                ui.listings = listings;
                match done {
                    Ok(done) => {
                        log::info!(
                            "Horizon: installed {} {} from the registry ({}, wasm={}, pack={}, deps={:?})",
                            done.id,
                            done.version,
                            if done.verified { "signed" } else { "unsigned" },
                            done.is_wasm,
                            done.is_resourcepack,
                            done.installed_deps,
                        );
                        let name = ui
                            .listing(&done.id)
                            .map_or(done.id.clone(), |l| l.name.clone());
                        if done.is_resourcepack {
                            outcome.pack_change =
                                Some(PackChange::Added(format!("file/{}.zip", done.id)));
                            let text = format!("{name} {} installed and applied.", done.version);
                            ui.message = Some((text, true));
                        } else {
                            for dep in &done.installed_deps {
                                mods.enabled.insert(dep.clone());
                                mods.disabled.remove(dep);
                            }
                            mods.enabled.insert(done.id.clone());
                            mods.disabled.remove(&done.id);
                            let mut text =
                                lang::tr("horizon.mods.browse.done", &[&name, &done.version]);
                            if !done.installed_deps.is_empty() {
                                text.push_str(&format!(
                                    " (+{} dependencies)",
                                    done.installed_deps.len()
                                ));
                            }
                            if done.needs_restart {
                                text.push_str(" Restart Horizon Xbox to load this mod.");
                                outcome.needs_restart = true;
                            }
                            ui.message = Some((text, true));
                            outcome.mods_changed = true;
                        }
                    }
                    Err(why) => {
                        log::warn!("Horizon: a registry mod wasn't installed: {why}");
                        let text = lang::tr("horizon.mods.browse.install_failed", &[&why]);
                        ui.message = Some((text, false));
                    }
                }
            }
            Finished::Removed(removed, index, listings) => {
                self.index = index;
                ui.uninstalling = None;
                ui.listings = listings;
                match removed {
                    Ok(removed) => {
                        log::info!(
                            "Horizon: removed {} (wasm={}, pack={})",
                            removed.id,
                            removed.is_wasm,
                            removed.is_resourcepack
                        );
                        if removed.is_resourcepack {
                            outcome.pack_change =
                                Some(PackChange::Removed(format!("file/{}.zip", removed.id)));
                            ui.message =
                                Some((format!("Removed resource pack {}.", removed.name), true));
                        } else {
                            mods.enabled.remove(&removed.id);
                            mods.disabled.remove(&removed.id);
                            let mut text = format!("Removed {}.", removed.name);
                            if removed.needs_restart {
                                text.push_str(" Restart Horizon Xbox to finish unloading it.");
                                outcome.needs_restart = true;
                            }
                            ui.message = Some((text, true));
                            outcome.mods_changed = true;
                        }
                    }
                    Err(why) => {
                        log::warn!("Horizon: a registry mod wasn't removed: {why}");
                        ui.message = Some((format!("Couldn't remove it: {why}"), false));
                    }
                }
            }
        }
        outcome.changed = before
            != (
                ui.status.clone(),
                ui.listings.clone(),
                ui.installing.clone(),
                ui.uninstalling.clone(),
                ui.message.clone(),
            );
        outcome
    }
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) {
    if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(work) {
        log::warn!("Horizon: {name} did not start: {e}");
    }
}

impl Game<'_> {
    /// Each frame: what the browser's worker finished.
    pub(super) fn drive_mod_browser(&mut self) {
        // The Browse mods page's layout reads the browser: a worker's answer
        // arriving makes the built page again at its next draw.
        let outcome = self.mod_jobs.poll(
            &mut self.ui.options.mod_browser,
            &mut self.settings.mods,
            self.player.is_some(),
        );
        if outcome.changed {
            self.ui.options.layout_changed();
        }
        if let Some(change) = outcome.pack_change {
            match change {
                PackChange::Added(pack_id) => {
                    if !self.settings.resource_packs.iter().any(|p| p == &pack_id) {
                        self.settings.resource_packs.push(pack_id);
                    }
                }
                PackChange::Removed(pack_id) => {
                    self.settings.resource_packs.retain(|p| p != &pack_id);
                }
            }
            self.settings.save(&Self::options_path());
            self.refresh_pack_lists();
            self.reload_packs();
        }
        if outcome.mods_changed {
            self.settings.save(&Self::options_path());
            self.ui.options.mods_screen = None;
            self.mods.startup_packages = None;
            self.start_mods();
            self.switch_mods();
            // A mod with blocks, items or worldgen waits for a restart: the
            // project page says so instead of "installed and on".
            if !outcome.needs_restart
                && let (Some(note), Some((message, _))) = (
                    &self.ui.options.mods_note,
                    &mut self.ui.options.mod_browser.message,
                )
            {
                *message = format!("{message} {note}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_completions_and_disconnects_report_visible_changes() {
        let (send, receive) = channel();
        let mut jobs = Jobs {
            running: Some(receive),
            index: None,
        };
        let mut ui = ModBrowser {
            status: Status::Loading,
            ..ModBrowser::default()
        };
        let mut mods = ModList::default();
        assert_eq!(jobs.poll(&mut ui, &mut mods, false), PollOutcome::default());
        send.send(Finished::Index(Err("offline".into()))).unwrap();
        assert!(jobs.poll(&mut ui, &mut mods, false).changed);
        assert_eq!(ui.status, Status::Failed("offline".into()));
        assert_eq!(jobs.poll(&mut ui, &mut mods, false), PollOutcome::default());

        let (send, receive) = channel();
        jobs.running = Some(receive);
        ui.status = Status::Loading;
        ui.installing = Some("ruby".into());
        drop(send);
        assert!(jobs.poll(&mut ui, &mut mods, false).changed);
        assert!(ui.installing.is_none());
        assert_eq!(ui.status, Status::Failed("the worker stopped".into()));
        assert_eq!(jobs.poll(&mut ui, &mut mods, false), PollOutcome::default());

        let (send, receive) = channel();
        jobs.running = Some(receive);
        ui.status = Status::Ready;
        drop(send);
        assert_eq!(jobs.poll(&mut ui, &mut mods, false), PollOutcome::default());
        assert_eq!(ui.status, Status::Ready);

        let (send, receive) = channel();
        jobs.running = Some(receive);
        ui.installing = Some("ruby".into());
        send.send(Finished::Installed(Err("offline".into()), None, Vec::new()))
            .unwrap();
        assert!(jobs.poll(&mut ui, &mut mods, false).changed);
        assert!(ui.installing.is_none());
        assert!(matches!(ui.message, Some((_, false))));
        assert!(mods.enabled.is_empty());
        assert!(jobs.index.is_none());
    }

    /// A reload that fails after one that worked (the launcher withdrew the
    /// index) leaves nothing of the old listings.
    #[test]
    fn a_failed_reload_clears_what_was_listed() {
        let index = Arc::new(Index::parse(r#"{"schema": 1, "projects": []}"#).unwrap());
        let (send, receive) = channel();
        let mut jobs = Jobs {
            running: Some(receive),
            index: Some(index),
        };
        let mut ui = ModBrowser {
            status: Status::Ready,
            listings: vec![Listing::default()],
            ..ModBrowser::default()
        };
        let mut mods = ModList::default();
        send.send(Finished::Index(Err("withdrawn".into()))).unwrap();
        assert!(jobs.poll(&mut ui, &mut mods, false).changed);
        assert!(ui.listings.is_empty() && jobs.index.is_none());
        assert_eq!(ui.status, Status::Failed("withdrawn".into()));
    }

    #[test]
    fn an_install_finishing_after_world_open_waits_to_enable_its_content() {
        let (send, receive) = channel();
        let mut jobs = Jobs {
            running: Some(receive),
            index: None,
        };
        let mut ui = ModBrowser::default();
        let mut mods = ModList::default();
        mods.disabled.insert("ruby".into());
        send.send(Finished::Installed(
            Ok(Done {
                id: "ruby".into(),
                version: "1.0".into(),
                verified: false,
                is_wasm: false,
                is_resourcepack: false,
                needs_restart: false,
                installed_deps: Vec::new(),
            }),
            None,
            Vec::new(),
        ))
        .unwrap();
        assert_eq!(jobs.poll(&mut ui, &mut mods, true), PollOutcome::default());
        assert!(mods.enabled.is_empty());
        assert!(mods.disabled.contains("ruby"));
        assert!(jobs.running.is_some());
        assert!(jobs.poll(&mut ui, &mut mods, false).mods_changed);
        assert!(mods.enabled.contains("ruby"));
        assert!(!mods.disabled.contains("ruby"));
        assert!(jobs.running.is_none());
    }
}
