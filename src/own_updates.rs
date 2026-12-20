// SPDX-License-Identifier: GPL-3.0-or-later
//! New versions of Suave through pacman. Every release on GitHub carries a small package
//! repository (`suave.db` beside the package), so once it's listed in pacman.conf, an
//! ordinary system update brings the newest Suave along.

use std::path::PathBuf;

/// Always the newest published release; drafts and pre-releases don't count.
pub const SERVER: &str = "https://github.com/nimblebrisk/suave/releases/latest/download";
/// Full primary-key fingerprint, pinned so an altered packaged key is rejected.
pub const FINGERPRINT: &str = "D88212357D5042D6D7A1E5C295E78EFE89B61E73";
const PUBLIC_KEY: &str = "/usr/share/pacman/keyrings/suave-release-signing.asc";

fn pacman_conf() -> PathBuf {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("SUAVE_PACMAN_CONF") {
        return path.into();
    }
    "/etc/pacman.conf".into()
}

fn verified_repository(conf: &str) -> bool {
    let mut in_repo = false;
    let mut siglevel_ok = false;
    for line in conf.lines() {
        let line = line.trim();
        if line == "[suave]" {
            in_repo = true;
            continue;
        }
        if in_repo && line.starts_with('[') {
            break;
        }
        if in_repo
            && let Some((key, value)) = line.split_once('=')
            && key.trim() == "SigLevel"
        {
            let options: Vec<_> = value.split_whitespace().collect();
            let rejects_signatures = [
                "Never",
                "Optional",
                "TrustAll",
                "PackageNever",
                "PackageOptional",
                "PackageTrustAll",
                "DatabaseNever",
                "DatabaseOptional",
                "DatabaseTrustAll",
            ];
            siglevel_ok = options.contains(&"Required")
                && options.contains(&"DatabaseRequired")
                && !options
                    .iter()
                    .any(|option| rejects_signatures.contains(option));
        }
    }
    in_repo && siglevel_ok
}

/// Whether this computer already gets Suave's updates.
pub fn enabled() -> bool {
    std::fs::read_to_string(pacman_conf()).is_ok_and(|c| verified_repository(&c))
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
        "set -eu\n\
         conf='{conf}'\n\
         url='{SERVER}'\n\
         key='{PUBLIC_KEY}'\n\
         expected='{FINGERPRINT}'\n\
         if ! curl -fsSL -o /dev/null \"$url/suave.db\" || ! curl -fsSL -o /dev/null \"$url/suave.db.sig\"; then\n\
         \x20   echo \"Suave's signed update repository can't be reached. Nothing was changed.\"\n\
         \x20   exit 1\n\
         fi\n\
         actual=$(gpg --show-keys --with-colons \"$key\" | awk -F: '$1 == \"fpr\" {{ print toupper($10); exit }}')\n\
         if [ \"$actual\" != \"$expected\" ]; then\n\
         \x20   echo \"The packaged Suave signing key does not match its pinned fingerprint. Nothing was changed.\"\n\
         \x20   exit 1\n\
         fi\n\
         if ! sudo pacman-key --add \"$key\" || ! sudo pacman-key --lsign-key \"$expected\"; then\n\
         \x20   echo \"Couldn't trust Suave's pinned signing key. Nothing was changed.\"\n\
         \x20   exit 1\n\
         fi\n\
         tmp=$(mktemp)\n\
         trap 'rm -f \"$tmp\"' EXIT HUP INT TERM\n\
         awk '\n\
         \x20   $0 == \"[suave]\" {{ skip = 1; next }}\n\
         \x20   skip && /^\\[/ {{ skip = 0 }}\n\
         \x20   !skip {{ print }}\n\
         ' \"$conf\" > \"$tmp\"\n\
         printf '\\n[suave]\\nSigLevel = Required DatabaseRequired\\nServer = %s\\n' \"$url\" >> \"$tmp\"\n\
         sudo install -m 644 \"$tmp\" \"$conf\"\n\
         sudo pacman -Syu\n\
         printf '\\nPress Enter to close. '; read -r _\n",
        conf = conf.display(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_section() {
        assert!(verified_repository(
            "[core]\n[suave]\nSigLevel = Required DatabaseRequired\nServer = x\n"
        ));
        assert!(!verified_repository(
            "[core]\n[suave]\nSigLevel = Optional TrustAll\n"
        ));
        assert!(!verified_repository(
            "[suave]\nSigLevel = Required DatabaseRequired TrustAll\n"
        ));
        assert!(!verified_repository(
            "[suave]\nSigLevel = Required\n[extra]\nSigLevel = DatabaseRequired\n"
        ));
    }

    #[test]
    fn generated_setup_requires_the_pinned_signed_repo() {
        let script = enable_script();
        assert!(script.contains(FINGERPRINT));
        assert!(script.contains("SigLevel = Required DatabaseRequired"));
        assert!(!script.contains("Optional TrustAll"));
        let status = std::process::Command::new("sh")
            .args(["-n", "-c", &script])
            .status()
            .unwrap();
        assert!(status.success());
    }
}
