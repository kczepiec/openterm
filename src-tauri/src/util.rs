use std::process::Command;

/// PATH extended with common install locations: GUI apps launched from Finder
/// get a minimal PATH that misses Homebrew, Docker Desktop, etc.
fn extended_path() -> String {
    let current = std::env::var("PATH").unwrap_or_default();
    #[cfg(windows)]
    {
        current
    }
    #[cfg(not(windows))]
    {
        let extra = [
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/Applications/Docker.app/Contents/Resources/bin",
            "/usr/bin",
            "/bin",
            "/usr/sbin",
            "/sbin",
        ];
        let mut parts: Vec<String> = current.split(':').filter(|s| !s.is_empty()).map(String::from).collect();
        for e in extra {
            if !parts.iter().any(|p| p == e) {
                parts.push(e.to_string());
            }
        }
        parts.join(":")
    }
}

/// Runs a program and returns stdout when it exits successfully.
pub fn run(program: &str, args: &[&str], cwd: Option<&str>) -> Option<String> {
    let mut cmd = Command::new(program);
    cmd.args(args).env("PATH", extended_path()).env("HOMEBREW_NO_AUTO_UPDATE", "1").env("HOMEBREW_NO_ENV_HINTS", "1");
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).to_string())
}
