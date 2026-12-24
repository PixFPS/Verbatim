//! What makes one app built on this crate different from another: its name, colors,
//! icon, folders and optional extra pages.
//!
//! An app is a small binary that fills in an [`AppSpec`] and calls [`run`](crate::run):
//!
//! ```no_run
//! # use verbatim::{AppSpec, VERBATIM};
//! fn main() -> eframe::Result<()> {
//!     verbatim::run(AppSpec {
//!         name: "Studio",
//!         window_title: "Studio",
//!         version: env!("CARGO_PKG_VERSION"),
//!         data_dirs: ("io", "studio", "Studio"),
//!         data_dir_env: "STUDIO_DATA_DIR",
//!         instance_name: "Studio.SingleInstance",
//!         update_feed: None,
//!         ..VERBATIM
//!     })
//! }
//! ```
//!
//! Fields taken from `..VERBATIM` keep Verbatim's value. Always set every field shown
//! above, or the app shares Verbatim's data, single-instance lock or updates.
//!
//! The spec is a runtime value, not a cargo feature, because a workspace build unifies
//! features and would mix the apps. One process runs one app: the first [`install`] wins.
//!
//! The executable's own icon comes from its resources. Embed the `.ico` with resource
//! id 1 in the app's build script, as this crate's does, for Explorer and the taskbar.

use crate::ext::Extension;
use crate::storage::AppSettings;
use crate::theme::Palette;
use chrono::{DateTime, FixedOffset};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Clone, Copy)]
pub struct AppSpec {
    /// Brand text, and every place the interface mentions the app by name.
    pub name: &'static str,
    pub window_title: &'static str,
    /// `env!("CARGO_PKG_VERSION")` of the binary crate.
    pub version: &'static str,
    /// The `ProjectDirs::from` triple: qualifier, organization, application.
    pub data_dirs: (&'static str, &'static str, &'static str),
    /// Environment variable that points a copy at its own data folder.
    pub data_dir_env: &'static str,
    /// Where models live. `None` is `<data dir>/models`. Ignored while the
    /// `data_dir_env` override is set, so a test copy never touches shared models.
    pub shared_models_dir: Option<fn() -> PathBuf>,
    /// Base name of the single-instance mutex, without `Local\`.
    pub instance_name: &'static str,
    pub icon_ico: &'static [u8],
    /// Endings of files the app writes beside a project, such as `.notes-summary.json` for
    /// `<project>.notes-summary.json` or `<track>.notes-summary.json`. They go when the project is
    /// deleted. Use `.<app>-<what>.json` in small letters: every app knows that rule, so
    /// the files also go when another app deletes the project. Any other ending is only known
    /// to the app that lists it here.
    pub extra_sidecar_suffixes: &'static [&'static str],
    /// Only for an app where people can correct the date of a recording. The search then goes by
    /// the corrected date.
    pub corrected_dates: Option<CorrectedDates>,
    pub palette: Palette,
    /// Draws the emblem beside the name. [`crate::paint::brand_mark`] follows the palette.
    pub brand_mark: fn(&mut egui::Ui),
    /// Changes the settings a new data folder starts with. Saved settings are left alone.
    pub first_settings: Option<fn(&mut AppSettings)>,
    /// `None` hides all update UI and never checks.
    pub update_feed: Option<UpdateFeed>,
    pub extension: Option<fn(&eframe::CreationContext<'_>) -> Box<dyn Extension>>,
}

/// A small file beside a project that holds the date someone gave its recording.
#[derive(Clone, Copy)]
pub struct CorrectedDates {
    /// One of [`AppSpec::extra_sidecar_suffixes`].
    pub suffix: &'static str,
    /// Gets the file, and waits a moment if it is in use. `None` if there is none, or it can't
    /// be read.
    pub read: fn(&Path) -> Option<DateTime<FixedOffset>>,
}

impl CorrectedDates {
    /// `call<suffix>` for `call.verbatim.json`.
    pub fn file(&self, project: &Path) -> PathBuf {
        let name = project.file_name().unwrap_or_default().to_string_lossy();
        project.with_file_name(format!("{}{}", name.strip_suffix(".verbatim.json").unwrap_or(&name), self.suffix))
    }
}

/// GitHub releases holding `<installer_prefix>-Setup-<version>-x64.exe` and `SHA256SUMS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpdateFeed {
    /// `owner/name` on GitHub. Release tags are `v<version>`.
    pub repo: &'static str,
    pub installer_prefix: &'static str,
    /// Key under `HKEY_CURRENT_USER` where the installer leaves its update-check choice.
    pub registry_key: &'static str,
}

/// Verbatim itself.
pub const VERBATIM: AppSpec = AppSpec {
    name: "Verbatim",
    window_title: "Verbatim · Audio Transcription & Speaker Workbench",
    version: env!("CARGO_PKG_VERSION"),
    data_dirs: ("io", "verbatim", "Verbatim"),
    data_dir_env: "VERBATIM_DATA_DIR",
    shared_models_dir: None,
    instance_name: "Verbatim.SingleInstance",
    icon_ico: include_bytes!("../assets/verbatim.ico"),
    extra_sidecar_suffixes: &[],
    corrected_dates: None,
    palette: Palette::VIOLET,
    brand_mark: crate::paint::brand_mark,
    first_settings: None,
    update_feed: Some(UpdateFeed {
        repo: "PixFPS/Verbatim",
        installer_prefix: "Verbatim",
        registry_key: r"Software\Verbatim",
    }),
    extension: None,
};

static ACTIVE: OnceLock<AppSpec> = OnceLock::new();

/// Makes `spec` the one this process uses. [`run`](crate::run) calls it; tests that draw
/// widgets or read paths without `run` call it first. Later calls change nothing.
pub fn install(spec: AppSpec) -> &'static AppSpec {
    ACTIVE.get_or_init(|| spec)
}

/// The running app's spec. Panics before [`install`], rather than quietly using
/// another app's data folder. This crate's unit tests get Verbatim's.
pub fn spec() -> &'static AppSpec {
    #[cfg(test)]
    return ACTIVE.get_or_init(|| VERBATIM);
    #[cfg(not(test))]
    ACTIVE.get().expect("call verbatim::run or verbatim::spec::install first")
}

pub fn app_name() -> &'static str {
    spec().name
}

impl AppSpec {
    /// The data folder named by `data_dir_env`, when set.
    pub fn data_dir_override(&self) -> Option<PathBuf> {
        std::env::var_os(self.data_dir_env)
            .filter(|v| !v.is_empty())
            .map(|v| std::path::absolute(PathBuf::from(&v)).unwrap_or_else(|_| v.into()))
    }

    /// Someone wanted a data folder of its own and gave none, as a script with a wrong name in
    /// it does. The everyday folder would be a surprise.
    pub fn check_data_dir(&self) -> anyhow::Result<()> {
        let empty = std::env::var_os(self.data_dir_env).is_some_and(|v| v.is_empty());
        anyhow::ensure!(!empty, "{} is set, but to nothing. Give it a folder, or remove it.", self.data_dir_env);
        Ok(())
    }

    /// Settings, queue, projects and logs. Not created here.
    pub fn data_dir(&self) -> PathBuf {
        self.data_dir_override().unwrap_or_else(|| {
            let what = format!("the data folder ({} is not set)", self.data_dir_env);
            crate::this_pc::only_the_app(&what, || self.real_data_dir())
        })
    }

    /// Where the app's data is without an override. Only the name of it: use
    /// [`data_dir`](Self::data_dir) to get at it.
    #[doc(hidden)]
    pub fn real_data_dir(&self) -> PathBuf {
        let (qualifier, organization, application) = self.data_dirs;
        directories::ProjectDirs::from(qualifier, organization, application)
            .map(|dirs| dirs.data_local_dir().to_path_buf())
            .unwrap_or_else(|| PathBuf::from(format!(".{}_data", self.slug())))
    }

    /// What the apps built on this crate share: this app's data folder, wherever the app runs. A
    /// copy with a data folder of its own keeps to that.
    pub fn shared_data_dir(&self) -> PathBuf {
        self.data_dir_override().unwrap_or_else(|| VERBATIM.data_dir())
    }

    /// The word pack files, one list for all apps built on this crate. Not created here.
    pub fn word_packs_dir(&self) -> PathBuf {
        self.shared_data_dir().join("wordpacks")
    }

    pub fn models_dir(&self) -> PathBuf {
        match (self.data_dir_override(), self.shared_models_dir) {
            (None, Some(shared)) => shared(),
            _ => self.data_dir().join("models"),
        }
    }

    /// A copy started with its own data folder says so in its title, and only finds
    /// (and hands files to) another copy using that same folder.
    pub fn full_title(&self) -> String {
        self.title_for(self.data_dir_override().as_deref())
    }

    pub(crate) fn title_for(&self, data_dir: Option<&Path>) -> String {
        match data_dir {
            Some(dir) => format!("{} · Test copy ({})", self.window_title, dir.display()),
            None => self.window_title.to_string(),
        }
    }

    pub fn mutex_name(&self) -> String {
        // One folder can be spelled in many ways, such as with a drive letter or a short name.
        let dir = self.data_dir_override().map(|dir| match dir.canonicalize() {
            Ok(real) => real.to_string_lossy().trim_start_matches(r"\\?\").into(),
            Err(_) => dir,
        });
        self.mutex_name_for(dir.as_deref())
    }

    pub(crate) fn mutex_name_for(&self, data_dir: Option<&Path>) -> String {
        let base = format!("Local\\{}", self.instance_name);
        match data_dir {
            // FNV-1a: stable across builds, so two builds sharing one folder still exclude each other.
            Some(dir) => {
                let key = dir.to_string_lossy().to_lowercase();
                let hash = key.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
                format!("{base}.{hash:016x}")
            }
            None => base,
        }
    }

    /// `Name/1.2.3`, for downloads and update checks.
    pub fn user_agent(&self) -> String {
        format!("{}/{}", self.name, self.version)
    }

    /// The name for files and folders: lowercase, with `_` for anything unusual.
    pub fn slug(&self) -> String {
        self.name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect()
    }

    /// Temporary folder for files fetched from a link. A copy with its own data folder keeps them
    /// there, so copies never clean up after each other.
    pub fn url_import_dir(&self) -> PathBuf {
        self.data_dir_override().unwrap_or_else(|| crate::this_pc::only_the_app("the folder for links", std::env::temp_dir))
            .join(format!("{}_url_imports", self.slug()))
    }
}

/// The installer looks for a running copy by this name.
#[test]
fn the_installer_knows_the_running_app() {
    let script = include_str!("../installer/Verbatim.iss");
    assert!(script.contains(&format!("#define MyAppMutex \"{}\"", VERBATIM.instance_name)));
}

#[test]
fn verbatim_keeps_its_stored_names() {
    let app = VERBATIM;
    assert_eq!(app.mutex_name_for(None), "Local\\Verbatim.SingleInstance");
    assert_eq!(app.title_for(None), "Verbatim · Audio Transcription & Speaker Workbench");
    assert!(app.url_import_dir().ends_with("verbatim_url_imports"));
    assert_eq!(app.user_agent(), concat!("Verbatim/", env!("CARGO_PKG_VERSION")));
    #[cfg(windows)]
    assert!(app.real_data_dir().ends_with(r"verbatim\Verbatim\data"));
}

#[test]
fn a_test_copy_locks_only_its_own_data_folder() {
    let everyday = VERBATIM.mutex_name_for(None);
    let a = VERBATIM.mutex_name_for(Some(Path::new(r"C:\Verbatim-Test\baseline\data")));
    let b = VERBATIM.mutex_name_for(Some(Path::new(r"C:\Verbatim-Test\candidate\data")));
    assert!(a != everyday && b != everyday && a != b);
    assert_eq!(a, VERBATIM.mutex_name_for(Some(Path::new(r"c:\verbatim-test\BASELINE\data"))));
}

#[test]
fn the_app_uses_the_engines_client_setup() {
    speech_core::http::assert_one_client_setup(Path::new(env!("CARGO_MANIFEST_DIR")));
}

/// The interface is shared, so it must take the app's name from the spec. A line that
/// really means this project (its release page, say) belongs in this file.
#[test]
fn shared_code_never_hard_codes_the_app_name() {
    fn scan(dir: &Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                scan(&path, found);
            } else if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("src/spec.rs") {
                let text = std::fs::read_to_string(&path).unwrap();
                found.extend(hard_coded_names(&text).map(|(n, line)| format!("{}:{n}: {}", path.display(), line.trim())));
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut found = Vec::new();
    scan(&root.join("src"), &mut found);
    assert!(found.is_empty(), "Use spec::app_name() instead of the literal name:\n{}", found.join("\n"));

    let hits = |s: &str| hard_coded_names(s).count();
    assert_eq!(hits("ui.label(\"Verbatim can open it\");"), 1);
    assert_eq!(hits("/// Verbatim\nimpl VerbatimApp {}\nlet x = 1; // Verbatim\n"), 0);
    assert_eq!(hits("#[test]\nfn t() {\n    f(\"Verbatim\");\n}\nf(\"Verbatim\");"), 1);
}

/// Lines naming the app outside comments and tests.
#[cfg(test)]
fn hard_coded_names(text: &str) -> impl Iterator<Item = (usize, &str)> {
    // Inside a test item: the indentation its closing brace will have.
    let mut skipping: Option<usize> = None;
    text.lines().enumerate().filter_map(move |(i, line)| {
        let code = line.trim_start();
        let indent = line.len() - code.len();
        if let Some(at) = skipping {
            if indent == at && code.starts_with('}') {
                skipping = None;
            }
            return None;
        }
        if code.starts_with("#[test]") || code.starts_with("#[cfg(test)]") {
            skipping = Some(indent);
            return None;
        }
        let code = code.split("// ").next().unwrap_or_default();
        let named = !code.starts_with("//")
            && code.replace("VerbatimApp", "").replace("github.com/PixFPS/Verbatim", "").contains("Verbatim");
        named.then_some((i + 1, line))
    })
}
