//! Generic settings window.
//!
//! The `settings` binary calls [`run`] with no host callback. Another program
//! can link this crate, call [`set_on_change`], then [`run`].

mod app;
mod config;
mod hooks;
mod host;
mod i18n;
mod migrate;
mod palette;
mod record;
mod schema;
mod single_instance;
mod theme;
mod validation;

pub use hooks::{set_legacy_color_resolver, set_on_change, Change, Preview};

pub use record::{set_record_hook, RecordDraft, RecordValue};

pub use host::{ActionRequest, ActionResult, HostState, SettingsHost};

use std::path::PathBuf;

/// Open the settings window and block until it closes.
pub fn run() -> eframe::Result {
    run_with_host(None)
}

/// Use an embedded host or pass an optional --host-dir to the standalone executable.
pub fn run_with_host(host: Option<Box<dyn SettingsHost>>) -> eframe::Result {
    let (config_path, directory) = launch_paths(std::env::args_os().skip(1))
        .map_err(|error| eframe::Error::AppCreation(Box::new(error)))?;
    let config_path = config_path.unwrap_or_else(default_config_path);
    let host = host.or_else(|| {
        directory.map(|dir| Box::new(host::DirectoryHost(dir)) as Box<dyn SettingsHost>)
    });

    if !single_instance::acquire(&config_path) {
        return Ok(());
    }

    let schema = schema::load().expect("Failed to parse schema.toml");
    let mut config = config::ConfigStore::load(&config_path)
        .unwrap_or_else(|e| panic!("Failed to load config {config_path:?}: {e}"));

    if let Err(e) = migrate::run(&schema, &mut config) {
        eprintln!("warning: config migration failed: {e}");
    }

    for field in schema.tabs.iter().flat_map(|tab| tab.fields.iter().flatten()) {
        if let Some(key) = &field.record_id_key {
            config.ensure_record_ids(&field.key, key);
        }
    }
    if config.is_dirty() {
        if let Err(e) = config.save() {
            eprintln!("warning: could not save record identities: {e}");
        }
    }

    let parent_lang = schema
        .lang_key
        .as_deref()
        .and_then(|key| config.get_str(key))
        .map(str::to_owned);
    i18n::init(
        i18n::Lang::resolve(&schema.lang, parent_lang.as_deref()),
        &schema.ui_strings,
    );

    let viewport = egui::ViewportBuilder::default()
        .with_title(i18n::t().window_title)
        .with_inner_size(app::compute_window_size(&schema));
    #[cfg(not(target_os = "macos"))]
    let viewport = viewport.with_icon(std::sync::Arc::new(
        eframe::icon_data::from_png_bytes(include_bytes!("../assets/appicon.png"))
            .expect("failed to load app icon"),
    ));

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "settings",
        options,
        Box::new(|cc| Ok(Box::new(app::SettingsApp::new(cc, schema, config, host)))),
    )
}

fn launch_paths(
    mut args: impl Iterator<Item = std::ffi::OsString>,
) -> std::io::Result<(Option<PathBuf>, Option<PathBuf>)> {
    let mut config = None;
    let mut directory = None;
    while let Some(arg) = args.next() {
        if arg == "--host-dir" {
            if directory.is_some() {
                return Err(std::io::Error::other("duplicate --host-dir"));
            }
            let path = args
                .next()
                .filter(|path| !path.is_empty())
                .ok_or_else(|| std::io::Error::other("--host-dir requires a directory"))?;
            directory = Some(path.into());
        } else if config.is_none() {
            config = Some(arg.into());
        }
        // The original launcher ignored additional host-specific arguments.
    }
    Ok((config, directory))
}

fn default_config_path() -> PathBuf {
    if let Some(bundled) = bundled_config_path() {
        return bundled;
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("demo/config.toml")
}

#[cfg(target_os = "macos")]
fn bundled_config_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let macos_dir = exe.parent()?;
    if macos_dir.file_name().is_some_and(|n| n == "MacOS") {
        return Some(macos_dir.parent()?.join("Resources/config.toml"));
    }
    None
}

#[cfg(not(target_os = "macos"))]
fn bundled_config_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let path = exe.parent()?.join("config.toml");
    path.exists().then_some(path)
}

#[cfg(test)]
mod launch_tests {
    use super::launch_paths;
    use std::path::PathBuf;

    #[test]
    fn standalone_accepts_config_and_optional_host_in_either_order() {
        for args in [
            vec!["user.toml", "--host-dir", "host"],
            vec!["--host-dir", "host", "user.toml"],
        ] {
            let paths = launch_paths(args.into_iter().map(Into::into)).unwrap();
            assert_eq!(
                paths,
                (
                    Some(PathBuf::from("user.toml")),
                    Some(PathBuf::from("host"))
                )
            );
        }
        let paths = launch_paths(["user.toml"].into_iter().map(Into::into)).unwrap();
        assert_eq!(paths, (Some(PathBuf::from("user.toml")), None));
        assert_eq!(launch_paths(["user.toml", "--app-flag"].into_iter().map(Into::into)).unwrap(), paths);
        assert!(launch_paths(["--host-dir"].into_iter().map(Into::into)).is_err());
    }
}
