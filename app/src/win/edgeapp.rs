//! Starts Home Assistant as an app in Microsoft Edge. The rules are in
//! [`teams_ha_link::core::edgeapp`]; this only asks Windows for the web apps and starts Edge.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

use teams_ha_link::core::edgeapp::{self, EXTENSION, NotOpened};
use teams_ha_link::core::hapage::HaPage;
use windows::ApplicationModel::AppExtensions::AppExtensionCatalog;
use windows::core::HSTRING;
use windows_future::AsyncOperationCompletedHandler;

/// How long to wait for Windows to complete the list of web apps (measured: a few dozen ms
/// in all). It covers only that wait: the calls that open the catalog, start the search and
/// read the answer have no limit.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(3);

/// Opens `page` in the app; on an error nothing was started. Asks Windows anew every time.
/// Can take [`LOOKUP_TIMEOUT`] or longer, so never on the engine or window thread.
pub fn open(page: &HaPage) -> Result<(), NotOpened> {
    edgeapp::open(page, descriptions, edge, |exe, args| {
        command(exe, args).spawn().map(|_| ())
    })
}

/// The descriptions of the web apps that Edge installed for this user. `None` when Windows
/// does not answer (in time).
fn descriptions() -> Option<Vec<String>> {
    let search = AppExtensionCatalog::Open(&HSTRING::from(EXTENSION))
        .and_then(|catalog| catalog.FindAllAsync())
        .ok()?;
    let (tx, rx) = mpsc::channel();
    // Windows calls this at once when the search is already done.
    search
        .SetCompleted(&AsyncOperationCompletedHandler::new(move |_, _| {
            let _ = tx.send(());
            Ok(())
        }))
        .ok()?;
    if rx.recv_timeout(LOOKUP_TIMEOUT).is_err() {
        // Nobody reads the answer any more.
        let _ = search.Cancel();
        return None;
    }
    let apps = search.GetResults().ok()?;
    let texts = apps.into_iter().filter_map(|app| app.Description().ok());
    Some(texts.map(|d| d.to_string_lossy()).collect())
}

/// Edge where its installer for all users puts it. Windows names the Program Files folders
/// itself; only an administrator can write there. Never through PATH, an environment variable
/// or the current folder. A copy of Edge in the user's own folder does not count.
fn edge() -> Option<PathBuf> {
    super::paths::program_files()
        .into_iter()
        .map(|p| p.join(r"Microsoft\Edge\Application\msedge.exe"))
        .find(|p| p.is_absolute() && p.is_file())
}

/// No shell: Windows starts exactly this file, and every argument is quoted where needed.
fn command(exe: &Path, args: &[String]) -> Command {
    let mut c = Command::new(exe);
    c.args(args).current_dir(exe.parent().unwrap_or(exe));
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The app is not a package itself; Windows must still answer.
    #[test]
    fn windows_lists_the_web_apps() {
        assert!(descriptions().is_some());
    }

    /// Not a test by itself: [`arguments_arrive_whole`] starts it and reads what it prints.
    #[test]
    fn prints_its_arguments() {
        for a in std::env::args() {
            println!("[{a}]");
        }
    }

    /// A space in the profile and the characters of a page do not split an argument.
    #[test]
    fn arguments_arrive_whole() {
        let sent = [
            "--profile-directory=Profile 1",
            "--app-launch-url-for-shortcuts-menu-item=https://ha.example.com/x?a=1&b=2#c",
        ];
        let mut args = vec![
            "--exact".to_owned(),
            "win::edgeapp::tests::prints_its_arguments".to_owned(),
            "--nocapture".to_owned(),
            "--".to_owned(),
        ];
        args.extend(sent.map(str::to_owned));
        let out = command(&std::env::current_exe().unwrap(), &args)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        for a in sent {
            assert!(text.contains(&format!("[{a}]")), "{text}");
        }
    }
}
