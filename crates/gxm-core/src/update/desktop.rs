//! An AppImage replaces itself in place. An integrator's copy of its artwork lives outside
//! the image, so refresh it on launch, before Wayland looks up the first window's app id.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use crate::env::DesktopInstall;

const MANAGED: &str = "X-GitExMachina-Managed=true";

/// Only the packaged GUI participates. A read-only home must never prevent launch.
pub fn prepare(id: &str) -> io::Result<()> {
    if let Some(install) = DesktopInstall::from_process() {
        refresh(&install, id)?;
    }
    Ok(())
}

fn refresh(install: &DesktopInstall, id: &str) -> io::Result<()> {
    let icons = Path::new("icons/hicolor");
    let mut changed = None;
    for size in fs::read_dir(install.share.join(icons))? {
        let icon = icons.join(size?.file_name()).join(format!("apps/{id}.png"));
        let source = install.share.join(&icon);
        if !source.is_file() {
            continue;
        }
        let target = install.data.join(icon);
        if replace_if_changed(&target, &fs::read(source)?)? {
            changed = Some(target);
        }
    }
    // Icon theme caches watch the top-level theme directory's modification time.
    if let Some(target) = changed {
        fs::File::open(install.data.join(icons))?.set_modified(target.metadata()?.modified()?)?;
    }

    // Older launchers have a different filename. Keep their pins and menu entries,
    // adding just the association Wayland needs. Never rewrite a third-party launcher.
    let entry = format!("applications/{id}.desktop");
    let target = install.data.join(&entry);
    match fs::read_to_string(&target) {
        Ok(existing) if !existing.lines().any(|line| line == MANAGED) => return Ok(()),
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let template = fs::read_to_string(install.share.join(entry))?;
    let exec = command(&install.image)?;
    let launcher = template.replace("Exec=git-ex-machina %U", &exec);
    let text = format!("{}\nNoDisplay=true\n{MANAGED}\n", launcher.trim_end());
    replace_if_changed(&target, text.as_bytes())?;
    Ok(())
}

/// Exec is parsed twice. Quote special characters inside a single argument, then escape
/// those backslashes for the desktop entry. Literal percent signs are doubled field codes.
fn command(image: &Path) -> io::Result<String> {
    let path = image.to_str().filter(|s| !s.contains(['\n', '\r'])).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "the AppImage path cannot be represented in a desktop entry")
    })?;
    let mut quoted = String::new();
    for ch in path.chars() {
        match ch {
            '\\' | '"' | '$' | '\x60' => quoted.push('\\'),
            '%' => quoted.push('%'),
            _ => {}
        }
        quoted.push(ch);
    }
    Ok(format!("Exec=\"{}\" %U", quoted.replace('\\', "\\\\")))
}

/// Replace complete files atomically, and leave unchanged files (and KDE's caches) alone.
fn replace_if_changed(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    if fs::read(path).is_ok_and(|old| bytes == old) {
        return Ok(false);
    }
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    file.persist(path)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rebrand_updates_the_old_icons_and_keeps_existing_launchers() -> io::Result<()> {
        let home = tempfile::tempdir()?;
        let mut install = DesktopInstall {
            image: home.path().join("My Applications/Git 100%.AppImage"),
            share: home.path().join("bundle/usr/share"),
            data: home.path().join("desktop"),
        };
        let icon = "icons/hicolor/256x256/apps/test.png";
        let launcher = "applications/test.desktop";
        let pinned = install.data.join("applications/git-ex-machina.desktop");
        let desktop = install.data.join(launcher);
        let target = install.data.join(icon);
        replace_if_changed(&install.share.join(launcher), b"[Desktop Entry]\nExec=git-ex-machina %U\nIcon=test\n")?;
        replace_if_changed(&install.share.join(icon), b"new")?;
        replace_if_changed(&target, b"old")?;
        replace_if_changed(&pinned, b"custom launcher")?;

        refresh(&install, "test")?;
        assert_eq!(fs::read(&target)?, b"new");
        let entry = fs::read_to_string(&desktop)?;
        assert!(entry.contains("My Applications/Git 100%%.AppImage\" %U"));
        assert!(entry.contains("NoDisplay=true"));
        assert_eq!(fs::read(&pinned)?, b"custom launcher");

        // No rewrite on ordinary launches, but a moved AppImage updates its own entry.
        use std::os::unix::fs::MetadataExt as _;
        let inode = |file: &Path| file.metadata().map(|m| m.ino());
        let before = (inode(&target)?, inode(&desktop)?);
        refresh(&install, "test")?;
        assert_eq!(before, (inode(&target)?, inode(&desktop)?));
        install.image = home.path().join("Moved.AppImage");
        refresh(&install, "test")?;
        assert!(fs::read_to_string(&desktop)?.contains("Moved.AppImage"));

        fs::write(&desktop, "third-party integration")?;
        fs::write(install.share.join(icon), b"next release")?;
        refresh(&install, "test")?;
        assert_eq!(fs::read(&target)?, b"next release");
        assert_eq!(fs::read(&desktop)?, b"third-party integration");
        Ok(())
    }

    #[test]
    fn the_launcher_keeps_the_entire_path_in_one_argument() -> io::Result<()> {
        assert_eq!(command(Path::new("/a/$b\"c\\d%u"))?, r#"Exec="/a/\\$b\\"c\\\\d%%u" %U"#);
        assert!(command(Path::new("/a/b\nExec=stuff")).is_err());
        Ok(())
    }
}
