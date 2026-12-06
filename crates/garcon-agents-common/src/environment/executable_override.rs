use garcon_js::path::{posix, win32};

pub fn resolve_executable_override(command: &str, platform: Option<&str>, cwd: &str) -> String {
    if platform.map_or(cfg!(windows), |platform| platform == "win32") {
        if win32::is_absolute(command) || win32::basename(command) == command {
            return command.to_owned();
        }
        win32::resolve(cwd, &[command])
    } else {
        if posix::is_absolute(command) || posix::basename(command) == command {
            return command.to_owned();
        }
        posix::resolve(cwd, &[command])
    }
}
