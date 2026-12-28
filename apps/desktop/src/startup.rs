//! Windows logon is a per-user choice. Reading it never creates a key.
//! Never replace or delete an entry belonging to another installation.
use std::{io, path::Path};
use winreg::{
    RegKey, RegValue,
    enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE},
    types::ToRegValue,
};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const NAME: &str = "RustSteam";
const LEGACY_NAME: &str = "AuroraMulti";

fn previous_exe(local: &Path, exe: &Path) -> Option<std::path::PathBuf> {
    let programs = local.join("Programs");
    let installed = programs.join(r"RustSteam\ruststeam.exe");
    (local.is_absolute() && installed.as_os_str().eq_ignore_ascii_case(exe.as_os_str()))
        .then(|| programs.join(r"Aurora Multi-comptes\aurora.exe"))
}

/// Carry over only an existing opt-in from this user's previous MSI.
/// A separate or portable copy must never claim another copy's startup entry.
#[cfg(not(test))]
pub fn migrate_startup() -> io::Result<()> {
    let Some(local) = std::env::var_os("LOCALAPPDATA") else { return Ok(()) };
    let exe = std::env::current_exe()?;
    let Some(old) = previous_exe(Path::new(&local), &exe) else { return Ok(()) };
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let run = user.open_subkey_with_flags(RUN, KEY_QUERY_VALUE)?;
    let legacy = command(&old)?;
    if !owned(run.get_raw_value(LEGACY_NAME), &legacy)? || owned(run.get_raw_value(NAME), &command(&exe)?)? {
        return Ok(());
    }
    // Do not re-enable a startup item the user disabled in Task Manager.
    if let Ok(approved) = user.open_subkey_with_flags(
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run",
        KEY_QUERY_VALUE,
    ) && let Ok(value) = approved.get_raw_value(LEGACY_NAME)
        && value.bytes.first() != Some(&2)
    {
        return Ok(());
    }
    let run = user.open_subkey_with_flags(RUN, KEY_QUERY_VALUE | KEY_SET_VALUE)?;
    if registration(Some(true))? && owned(run.get_raw_value(LEGACY_NAME), &legacy)? {
        run.delete_value(LEGACY_NAME)?;
    }
    Ok(())
}

fn command(exe: &Path) -> io::Result<String> {
    let path = exe
        .to_str()
        .filter(|s| !s.contains(['"', '\0']) && exe.is_absolute())
        .ok_or_else(|| io::Error::other("Chemin de l’application non valide."))?;
    let quoted = format!("\"{path}\"");
    if quoted.encode_utf16().count() >= 260 {
        return Err(io::Error::other(
            "Chemin trop long pour le démarrage Windows.",
        ));
    }
    Ok(quoted)
}

fn owned(value: io::Result<RegValue<'_>>, command: &str) -> io::Result<bool> {
    match value {
        Ok(v) if v == command.to_reg_value() => Ok(true),
        Ok(_) => Err(io::Error::other(
            "Une autre commande utilise cette entrée de démarrage. Elle a été conservée.",
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

pub fn registration(change: Option<bool>) -> io::Result<bool> {
    let command = command(&std::env::current_exe()?)?;
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let access = KEY_QUERY_VALUE | if change.is_some() { KEY_SET_VALUE } else { 0 };
    let run = match user.open_subkey_with_flags(RUN, access) {
        Ok(key) => key,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if change != Some(true) {
                return Ok(false);
            }
            user.create_subkey_with_flags(RUN, access)?.0
        }
        Err(e) => return Err(e),
    };
    let read = || owned(run.get_raw_value(NAME), &command);
    let enabled = read()?;
    let Some(want) = change.filter(|v| *v != enabled) else {
        return Ok(enabled);
    };
    if want {
        run.set_value(NAME, &command)?;
    } else {
        run.delete_value(NAME)?;
    }
    if read()? != want {
        return Err(io::Error::other("Windows n’a pas enregistré ce choix."));
    }
    Ok(want)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_matching_install_can_migrate_startup() {
        let local = Path::new(r"C:\Users\Me\AppData\Local");
        let path = local.join(r"Programs\RustSteam\RustSteam.exe");
        assert_eq!(previous_exe(local, &path), Some(local.join(r"Programs\Aurora Multi-comptes\aurora.exe")));
        assert_eq!(previous_exe(local, Path::new(r"D:\RustSteam\ruststeam.exe")), None);
        assert_eq!(previous_exe(local, &path.with_file_name("test.exe")), None);
    }

    #[test]
    fn only_our_quoted_executable_is_accepted() {
        let path = Path::new(r"C:\Mes applis\Édition\programme.exe");
        let cmd = command(path).unwrap();
        assert_eq!(cmd, r#""C:\Mes applis\Édition\programme.exe""#);
        assert!(owned(Ok(cmd.to_reg_value()), &cmd).unwrap());
        for other in [
            r#""D:\copie\programme.exe""#,
            "autre",
            &format!("{cmd} --test"),
        ] {
            assert!(owned(Ok(other.to_reg_value()), &cmd).is_err());
        }
        assert!(!owned(Err(io::ErrorKind::NotFound.into()), &cmd).unwrap());
        assert!(owned(Err(io::ErrorKind::PermissionDenied.into()), &cmd).is_err());
        assert!(command(Path::new("relatif.exe")).is_err());
        assert!(command(Path::new(&format!(r"C:\{}.exe", "a".repeat(255)))).is_err());
    }
}
