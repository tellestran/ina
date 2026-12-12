//! The manual update check against Ina's latest stable GitHub release.

use std::cmp::Ordering;
use std::time::Duration;

use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{MainThreadMarker, msg_send};
use objc2_foundation::{NSBundle, NSString};
use rune::{El, Tx, row};
use rune_kit::Dialog;
use semver::Version;
use serde::Deserialize;
use ureq::tls::{RootCerts, TlsConfig};

use crate::{app::App, theme::Theme, ui};

const CURRENT: &str = env!("CARGO_PKG_VERSION");
const RELEASES: &str = "https://github.com/tellestran/ina/releases";

/// Owns Sparkle's native controller for the life of the app. Cargo builds without
/// the framework use the GitHub release check below.
pub struct Sparkle(Retained<AnyObject>);

impl Sparkle {
    pub fn check(controller: &mut Option<Self>) -> bool {
        let Some(main) = MainThreadMarker::new() else {
            return false;
        };
        if controller.is_none() {
            *controller = Self::load(main);
        }
        let Some(Self(controller)) = controller else {
            return false;
        };
        // SAFETY: load created an SPUStandardUpdaterController on the main thread.
        unsafe {
            let _: () = msg_send![&**controller, checkForUpdates: None::<&AnyObject>];
        }
        true
    }

    fn load(_main: MainThreadMarker) -> Option<Self> {
        let bundle = NSBundle::mainBundle();
        bundle.objectForInfoDictionaryKey(&NSString::from_str("SUFeedURL"))?;
        let frameworks = bundle.privateFrameworksPath()?;
        let path = NSString::from_str(&format!("{frameworks}/Sparkle.framework"));
        let framework = NSBundle::bundleWithPath(&path)?;
        // SAFETY: this framework is loaded from Ina's own signed bundle. These
        // selectors are the public SPUStandardUpdaterController API in Sparkle 2.
        unsafe {
            framework.loadAndReturnError().ok()?;
            let class = AnyClass::get(c"SPUStandardUpdaterController")?;
            let controller: Allocated<AnyObject> = msg_send![class, alloc];
            let controller: Option<Retained<AnyObject>> = msg_send![
                controller,
                initWithStartingUpdater: Bool::YES,
                updaterDelegate: None::<&AnyObject>,
                userDriverDelegate: None::<&AnyObject>
            ];
            controller.map(Self)
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Update {
    Checking,
    Current,
    Available(Version),
    Failed,
}

pub fn check() -> Update {
    fetch().unwrap_or(Update::Failed)
}

fn fetch() -> Option<Update> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(true)
        .timeout_global(Some(Duration::from_secs(10)))
        .tls_config(
            TlsConfig::builder()
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into();
    let mut response = agent
        .get("https://api.github.com/repos/tellestran/ina/releases/latest")
        .header("User-Agent", concat!("Ina/", env!("CARGO_PKG_VERSION")))
        .header("Accept", "application/vnd.github+json")
        .call()
        .ok()?;
    let body = response.body_mut().read_to_vec().ok()?;
    compare_release(&body, CURRENT)
}

fn compare_release(body: &[u8], current: &str) -> Option<Update> {
    #[derive(Deserialize)]
    struct Release {
        tag_name: String,
    }

    let release: Release = serde_json::from_slice(body).ok()?;
    let latest = Version::parse(release.tag_name.strip_prefix('v')?).ok()?;
    let installed = Version::parse(current).ok()?;
    Some(if latest.cmp_precedence(&installed) == Ordering::Greater {
        Update::Available(latest)
    } else {
        Update::Current
    })
}

pub fn dialog(th: &Theme, update: &Update, layers: &mut Vec<El>) {
    let (title, description) = match update {
        Update::Checking => (
            "Checking for updates…",
            format!("You’re running Ina {CURRENT}."),
        ),
        Update::Current => (
            "You’re up to date",
            format!("You’re running Ina {CURRENT}."),
        ),
        Update::Available(version) => (
            "An update is available",
            format!("Ina {version} is available. You’re running Ina {CURRENT}."),
        ),
        Update::Failed => (
            "Couldn’t check for updates",
            "Ina couldn’t get the latest release from GitHub. Try again in a moment.".into(),
        ),
    };
    let mut dialog = Dialog::new("update", title)
        .open(true)
        .width(380.0)
        .fit()
        .description(description)
        .on_close(|a: &mut App| a.update = None);
    let action = match update {
        Update::Available(version) => {
            let url = format!("{RELEASES}/tag/v{version}");
            Some(ui::action(
                th,
                "open-update-release",
                "View release",
                move |a, tx| {
                    a.update = None;
                    if let Err(e) = tx.open_url_then(&url, |a: &mut App, result, _: &mut Tx| {
                        if let Err(e) = result {
                            a.say(format!("Could not open the release page: {e}"));
                        }
                    }) {
                        a.say(format!("Could not open the release page: {e}"));
                    }
                },
            ))
        }
        Update::Failed => Some(ui::action(th, "retry-update", "Try again", |a, _| {
            a.check_for_updates()
        })),
        _ => None,
    };
    if let Some(action) = action {
        dialog = dialog.child(
            row()
                .justify_end()
                .px(ui::XL)
                .pb(ui::XL)
                .child(action.focusable(true)),
        );
    }
    dialog.build(&th.kit, layers);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_published_versions_numerically() {
        let release = br#"{"tag_name":"v0.10.0"}"#;
        assert_eq!(
            compare_release(release, "0.9.0"),
            Some(Update::Available(Version::new(0, 10, 0)))
        );
        assert_eq!(
            compare_release(release, "0.10.0-rc.1"),
            Some(Update::Available(Version::new(0, 10, 0)))
        );
        assert_eq!(
            compare_release(release, "0.10.0+local"),
            Some(Update::Current)
        );
        assert_eq!(compare_release(release, "0.11.0"), Some(Update::Current));
    }

    #[test]
    fn rejects_invalid_release_data() {
        assert_eq!(compare_release(br#"{"tag_name":"latest"}"#, CURRENT), None);
        assert_eq!(
            compare_release(br#"{"message":"API rate limit exceeded"}"#, CURRENT),
            None
        );
    }
}
