// SPDX-License-Identifier: GPL-3.0-or-later
//! New versions of Suave through pacman. Every release on GitHub carries a small package
//! repository (`suave.db` beside the package), so once it's listed in pacman.conf, an
//! ordinary system update brings the newest Suave along.

use std::path::PathBuf;

/// Always the newest published release; drafts and pre-releases don't count.
pub const SERVER: &str = "https://github.com/nimblebrisk/suave/releases/latest/download";

fn pacman_conf() -> PathBuf {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("SUAVE_PACMAN_CONF") {
        return path.into();
    }
    "/etc/pacman.conf".into()
}

fn listed(conf: &str) -> bool {
    conf.lines().any(|line| line.trim() == "[suave]")
}

/// Whether this computer already gets Suave's updates.
pub fn enabled() -> bool {
    std::fs::read_to_string(pacman_conf()).is_ok_and(|c| listed(&c))
}

/// Whether to offer it: only where pacman installed Suave.
pub fn possible() -> bool {
    #[cfg(debug_assertions)]
    if std::env::var_os("SUAVE_PACMAN_CONF").is_some() {
        return true;
    }
    std::path::Path::new("/usr/bin/suave").exists() && pacman_conf().exists()
}

/// Shell commands, for a terminal, that add the repository and update the system. Nothing
/// changes unless the server answers: a repository pacman can't reach stops all updates.
pub fn enable_script() -> String {
    let conf = pacman_conf();
    format!(
        "conf='{conf}'; url='{SERVER}'\n\
         if ! curl -fsSL -o /dev/null \"$url/suave.db\"; then\n\
         \x20   echo \"Suave's update server can't be reached. Nothing was changed.\"\n\
         elif grep -qx '\\[suave\\]' \"$conf\" || printf '\\n[suave]\\nSigLevel = Optional TrustAll\\nServer = %s\\n' \"$url\" | sudo tee -a \"$conf\" >/dev/null; then\n\
         \x20   sudo pacman -Syu\n\
         fi\n\
         printf '\\nPress Enter to close. '; read -r _\n",
        conf = conf.display(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_section() {
        assert!(listed("[core]\n[suave]\nServer = x\n"));
        assert!(!listed("[core]\n#[suave]\n"));
    }
}
