//! Updates of the installed VMA (ADR 0023): Velopack, from the Releases of the project's GitHub
//! page. At start-up a thread asks whether a newer version exists and downloads it (a delta
//! when it can); the window then says so. It is applied **when VMA closes** (or by « Redémarrer
//! et mettre à jour », which the window only offers while nothing records or streams): never
//! during a show. A VMA that was not installed by the installer (a build, the zip) is not
//! updated. Windows only for now.

use std::sync::atomic::Ordering;

/// Where the releases are.
#[cfg(windows)]
const RELEASES: &str = "https://github.com/Dnivaux/VMA";

/// The installer's hooks (install, update, uninstall): first thing in `main`; they may end or
/// restart the process.
pub fn installer_hooks() {
    #[cfg(windows)]
    velopack::VelopackApp::build().run();
}

/// The updater, if VMA was installed by its installer.
pub struct Updater {
    handle: vma_ui::Updates,
    #[cfg(windows)]
    ready: std::sync::Arc<std::sync::Mutex<Option<velopack::UpdateInfo>>>,
    #[cfg(windows)]
    manager: Option<std::sync::Arc<velopack::UpdateManager>>,
}

impl Updater {
    /// Starts looking for an update (unless `enabled` is false: a soak, `VMA_NO_UPDATE`).
    pub fn start(enabled: bool) -> Self {
        let handle = vma_ui::Updates::default();
        #[cfg(windows)]
        {
            let ready = std::sync::Arc::new(std::sync::Mutex::new(None));
            let manager = enabled.then(manager).flatten().map(std::sync::Arc::new);
            if let Some(manager) = &manager {
                tracing::info!(
                    version = %manager.get_current_version_as_string(),
                    "installed VMA: looking for an update"
                );
                let (m, r, h) = (
                    std::sync::Arc::clone(manager),
                    std::sync::Arc::clone(&ready),
                    handle.clone(),
                );
                let spawned = std::thread::Builder::new()
                    .name("vma-update".into())
                    .spawn(move || check(&m, &r, &h));
                if let Err(e) = spawned {
                    tracing::warn!(error = %e, "update thread not started");
                }
            }
            Self {
                handle,
                ready,
                manager,
            }
        }
        #[cfg(not(windows))]
        {
            let _ = enabled;
            Self { handle }
        }
    }

    /// What the window shows and asks.
    pub fn handle(&self) -> vma_ui::Updates {
        self.handle.clone()
    }

    /// VMA closes: a downloaded update is applied once it has (and VMA started again if the
    /// operator asked for it).
    pub fn at_exit(&self) {
        let restart = self.handle.restart.load(Ordering::Acquire);
        #[cfg(windows)]
        {
            let ready = self
                .ready
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if let (Some(manager), Some(update)) = (&self.manager, ready) {
                let args: [&str; 0] = [];
                match manager.wait_exit_then_apply_updates(&update, true, restart, args) {
                    Ok(()) => tracing::info!(
                        version = %update.TargetFullRelease.Version,
                        "update applied once VMA has closed"
                    ),
                    Err(e) => tracing::warn!(error = %e, "update not applied"),
                }
            }
        }
        #[cfg(not(windows))]
        let _ = restart;
    }
}

#[cfg(windows)]
fn manager() -> Option<velopack::UpdateManager> {
    let source = velopack::sources::GithubSource::new(RELEASES, None, false);
    match velopack::UpdateManager::new(source, None, None) {
        Ok(m) => Some(m),
        Err(e) => {
            tracing::info!(reason = %e, "not an installed VMA: no update");
            None
        }
    }
}

#[cfg(windows)]
fn check(
    manager: &velopack::UpdateManager,
    ready: &std::sync::Mutex<Option<velopack::UpdateInfo>>,
    handle: &vma_ui::Updates,
) {
    let update = match manager.check_for_updates() {
        Ok(velopack::UpdateCheck::UpdateAvailable(update)) => *update,
        Ok(_) => {
            tracing::info!("VMA is up to date");
            return;
        }
        Err(e) => {
            tracing::info!(reason = %e, "no update check (offline?)");
            return;
        }
    };
    let version = update.TargetFullRelease.Version.clone();
    tracing::info!(%version, "update found: downloading");
    if let Err(e) = manager.download_updates(&update, None) {
        tracing::warn!(%version, error = %e, "update not downloaded");
        return;
    }
    *ready
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(update);
    handle.set_ready(version);
}

/// The GStreamer next to `vma.exe` (the installed layout: `vma.exe` and its DLLs, then
/// `lib\gstreamer-1.0`, `libexec\gstreamer-1.0`; or the zip's, under `bin\`): its plugins, its
/// scanner, a registry of its own beside them, never an installed GStreamer. What `launch.ps1`
/// does for the zip, done by `vma.exe` itself (the installer starts it directly). Before any
/// thread.
#[cfg(not(windows))]
pub fn packaged_gstreamer() {}

#[cfg(windows)]
pub fn packaged_gstreamer() {
    let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(std::path::Path::to_path_buf))
    else {
        return;
    };
    let root = [dir.clone(), dir.join("..")]
        .into_iter()
        .find(|r| r.join("lib").join("gstreamer-1.0").is_dir());
    let Some(root) = root else {
        return;
    };
    if std::env::var_os("GST_PLUGIN_SYSTEM_PATH_1_0").is_some() {
        // Set by the launcher of the zip (or by hand): kept.
        return;
    }
    let mut path = std::ffi::OsString::from(dir.as_os_str());
    if let Some(old) = std::env::var_os("PATH") {
        path.push(";");
        path.push(old);
    }
    // Beside the plugins: the installed `current\` is replaced by each update, and the
    // registry made again with it (`%LOCALAPPDATA%\VMA` itself is Velopack's).
    let registry = root.join("gstreamer-registry.bin");
    let plugins = root.join("lib").join("gstreamer-1.0");
    let scanner = root
        .join("libexec")
        .join("gstreamer-1.0")
        .join("gst-plugin-scanner.exe");
    #[allow(unsafe_code)]
    // SAFETY: called first thing in `main`, before the log writer, the engine or any other
    // thread exists: nothing reads the environment concurrently.
    unsafe {
        std::env::set_var("PATH", path);
        std::env::set_var("GST_PLUGIN_SYSTEM_PATH_1_0", plugins);
        std::env::set_var("GST_PLUGIN_SCANNER_1_0", scanner);
        std::env::set_var("GST_REGISTRY_1_0", registry);
        std::env::remove_var("GST_PLUGIN_PATH_1_0");
        std::env::remove_var("GST_PLUGIN_PATH");
    }
}
