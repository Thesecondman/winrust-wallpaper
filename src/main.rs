#![windows_subsystem = "windows"]

mod catalog;
mod native;
mod tray;

use native::{china_day, download, validate, wallpaper, wide};
use std::{
    env,
    fs::{self, OpenOptions},
    io::{self, Write},
    os::windows::io::AsRawHandle,
    path::PathBuf,
    process::{Child, Command, Stdio},
    ptr::null,
    sync::OnceLock,
    time::{SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::{
    Foundation::*,
    Storage::FileSystem::*,
    System::{SystemInformation::GetLocalTime, Threading::*},
    UI::WindowsAndMessaging::*,
};

struct Paths {
    exe: PathBuf,
    mods: PathBuf,
    manifest: PathBuf,
    config: PathBuf,
    pictures: PathBuf,
    paused: PathBuf,
    original: PathBuf,
    log: PathBuf,
}
fn paths() -> &'static Paths {
    static PATHS: OnceLock<Paths> = OnceLock::new();
    PATHS.get_or_init(|| {
        let exe = env::current_exe().expect("current executable");
        let home = exe.parent().unwrap();
        let mods = PathBuf::from(env::var_os("APPDATA").expect("APPDATA")).join(r"WinRust\mods");
        Paths {
            pictures: home.join("pictures"),
            paused: home.join("paused"),
            original: home.join("original.txt"),
            log: home.join("rotation.log"),
            manifest: mods.join("bing-rotation.txt"),
            config: mods.join(r"settings\bing-rotation.ini"),
            exe,
            mods,
        }
    })
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn log(text: &str) {
    let mut t = SYSTEMTIME::default();
    unsafe { GetLocalTime(&mut t) };
    let path = &paths().log;
    if path.metadata().is_ok_and(|m| m.len() > 128 * 1024) {
        let _ = fs::write(path, "");
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(
            f,
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02} {text}",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
        );
    }
}

fn interval() -> u64 {
    fs::read_to_string(&paths().config)
        .unwrap_or_default()
        .trim_start_matches('\u{feff}')
        .lines()
        .filter_map(|line| line.split_once('='))
        .find(|(k, _)| k.trim() == "interval_seconds")
        .and_then(|(_, v)| v.trim().parse().ok())
        .filter(|v| (15..=86400).contains(v))
        .unwrap_or(3600)
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Action {
    Stop,
    Pause,
    Resume,
    Next,
    Startup,
    Attach,
    Timer,
}
const COMMANDS: [(&str, Action); 4] = [
    ("--stop", Action::Stop),
    ("--pause", Action::Pause),
    ("--resume", Action::Resume),
    ("--next", Action::Next),
];

fn named(label: &str) -> Vec<u16> {
    wide(&format!(r"Local\WinRust.BingRotation.{label}"))
}

// A short-lived process owns WinHTTP, WIC and the image buffers. The resident loop only
// accepts its validated filename, and remains responsive during slow downloads.
struct Job {
    child: Child,
    reason: &'static str,
    discard: bool,
}
impl Job {
    fn start(reason: &'static str) -> io::Result<Self> {
        let child = Command::new(&paths().exe)
            .arg("--prepare")
            .stdout(Stdio::piped())
            .spawn()?;
        Ok(Self {
            child,
            reason,
            discard: false,
        })
    }
    fn finish(self) -> io::Result<()> {
        let result = self.child.wait_with_output()?;
        if self.discard {
            return Ok(());
        }
        if !result.status.success() {
            return Err(io::Error::other("preparation failed"));
        }
        let key = String::from_utf8(result.stdout).map_err(io::Error::other)?;
        if !catalog::safe(key.trim()) {
            return Err(io::Error::other("invalid image id"));
        }
        let path = paths().pictures.join(format!("{}.jpg", key.trim()));
        if !paths().original.exists() {
            fs::write(&paths().original, wallpaper()?.to_string_lossy().as_bytes())?;
        }
        native::apply(&path)?;
        log(&format!("{} {}.jpg", self.reason, key.trim()));
        Ok(())
    }
}

fn wait_ms(paused: bool, busy: bool, due: u64, time: u64) -> u32 {
    if paused || busy {
        INFINITE
    } else {
        due.saturating_sub(time).min(86400) as u32 * 1000
    }
}

fn run(cmd: &str) -> io::Result<()> {
    let action = match cmd {
        "--run" => Action::Startup,
        "--attach" => Action::Attach,
        _ => {
            COMMANDS
                .iter()
                .find(|(s, _)| *s == cmd)
                .ok_or_else(|| io::Error::other("unknown command"))?
                .1
        }
    };
    // Process-lifetime named handles retain compatibility with the old command mod.
    let events =
        COMMANDS.map(|(label, _)| unsafe { CreateEventW(null(), 0, 0, named(label).as_ptr()) });
    if events.iter().any(|h| h.is_null()) {
        return Err(io::Error::last_os_error());
    }
    let mutex_name = named("worker");
    let mutex = unsafe { CreateMutexW(null(), 0, mutex_name.as_ptr()) };
    if mutex.is_null() {
        return Err(io::Error::last_os_error());
    }
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        if let Some(index) = COMMANDS.iter().position(|(_, a)| *a == action)
            && unsafe { SetEvent(events[index]) } == 0
        {
            return Err(io::Error::last_os_error());
        }
        return Ok(());
    }
    if action == Action::Stop {
        return Ok(());
    }
    let watch = unsafe {
        FindFirstChangeNotificationW(
            wide(&paths().mods.to_string_lossy()).as_ptr(),
            0,
            FILE_NOTIFY_CHANGE_FILE_NAME,
        )
    };
    if watch == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let mut paused = paths().paused.exists();
    let tray = tray::Tray::new(paused)?;
    let mut job: Option<Job> = None;
    let mut pending = Some(action);
    let mut due = now() + interval();
    log(&format!(
        "ready {cmd} interval={}s paused={paused}",
        interval()
    ));
    while paths().manifest.is_file() {
        if let Some(a) = pending.take() {
            if a == Action::Stop {
                break;
            }
            if a == Action::Pause || a == Action::Resume {
                paused = a == Action::Pause;
                if paused {
                    fs::write(&paths().paused, "")?;
                    if let Some(j) = &mut job {
                        j.discard = true;
                    }
                    log("paused");
                } else if paths().paused.exists() {
                    fs::remove_file(&paths().paused)?;
                }
                tray.show(paused);
            }
            let why = match a {
                Action::Next => Some("next"),
                Action::Resume => Some("resume"),
                Action::Startup if !paused => Some("startup"),
                Action::Timer if !paused => Some("timer"),
                _ => None,
            };
            if let Some(reason) = why {
                if let Some(j) = &mut job {
                    j.discard = false;
                    j.reason = reason;
                } else {
                    match Job::start(reason) {
                        Ok(worker) => job = Some(worker),
                        Err(e) => {
                            log(&format!("cannot start image worker: {e}"));
                            due = now() + interval().min(300);
                        }
                    }
                }
            }
        }
        let mut handles = [
            events[0],
            events[1],
            events[2],
            events[3],
            watch,
            std::ptr::null_mut(),
        ];
        let count = if let Some(j) = &job {
            handles[5] = j.child.as_raw_handle();
            6
        } else {
            5
        };
        let delay = wait_ms(paused, job.is_some(), due, now());
        let index = unsafe {
            MsgWaitForMultipleObjectsEx(
                count,
                handles.as_ptr(),
                delay,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            )
        };
        match index {
            WAIT_FAILED => return Err(io::Error::last_os_error()),
            WAIT_TIMEOUT => pending = Some(Action::Timer),
            0..=3 => pending = Some(COMMANDS[index as usize].1),
            4 => {
                if unsafe { FindNextChangeNotification(watch) } == 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            5 if job.is_some() => {
                let mut wait = interval();
                if let Err(e) = job.take().unwrap().finish() {
                    log(&format!("rotation failed: {e}"));
                    wait = wait.min(300);
                }
                due = now() + wait;
                if !paused {
                    log(&format!("next in {wait}s"));
                }
            }
            _ => pending = tray.pump(paused),
        }
    }
    if let Some(mut j) = job {
        let _ = j.child.kill();
        let _ = j.child.wait();
    }
    unsafe {
        FindCloseChangeNotification(watch);
    }
    log("stopped");
    Ok(())
}

fn main() {
    let arg = env::args().nth(1).unwrap_or_else(|| "--run".into());
    let result = match arg.as_str() {
        "--restore" => native::restore(),
        "--prepare" => wallpaper().and_then(|current| {
            let key = current
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            let chosen = catalog::prepare(key)?;
            writeln!(io::stdout(), "{chosen}")
        }),
        _ => run(&arg),
    };
    if let Err(e) = result {
        log(&format!("error {arg}: {e}"));
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timer_sleeps_until_due_and_suspends_during_pause_or_download() {
        assert_eq!(wait_ms(false, false, 3700, 100), 3_600_000);
        assert_eq!(wait_ms(false, false, 3700, 4500), 0);
        assert_eq!(wait_ms(true, false, 3700, 4500), INFINITE);
        assert_eq!(wait_ms(false, true, 3700, 4500), INFINITE);
    }
}
