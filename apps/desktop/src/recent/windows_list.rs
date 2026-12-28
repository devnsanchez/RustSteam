//! Windows Jump List, updated by the desktop UI thread after Taskbar::new
//! has initialized COM. Use the same implicit Windows identity as the
//! running executable and the existing, unbranded desktop shortcut.
use super::Game;
use std::collections::BTreeSet;
use std::path::Path;
use windows::Win32::Foundation::{E_ACCESSDENIED, E_FAIL};
use windows::Win32::Storage::EnhancedStorage::PKEY_Title;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER, StructuredStorage::PROPVARIANT};
use windows::Win32::UI::Shell::{
    Common::{IObjectArray, IObjectCollection},
    DestinationList, EnumerableObjectCollection, ICustomDestinationList, IShellLinkW,
    PropertiesSystem::IPropertyStore, ShellLink,
};
use windows::core::{HSTRING, IUnknown, Interface, Result};

fn shortcut(exe: &Path, title: &str, arg: &str, icon: Option<&Path>) -> Result<IShellLinkW> {
    let path = HSTRING::from(exe.as_os_str());
    // SAFETY: all string arguments live through the synchronous COM call.
    // The target always stays RustSteam, even when the icon comes from a game.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None::<&IUnknown>, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&path)?;
        link.SetArguments(&HSTRING::from(arg))?;
        if let Some(dir) = exe.parent() {
            link.SetWorkingDirectory(&HSTRING::from(dir.as_os_str()))?;
        }
        let icon = icon.filter(|p| p.is_file()).unwrap_or(exe);
        link.SetIconLocation(&HSTRING::from(icon.as_os_str()), 0)?;
        link.SetDescription(&HSTRING::from(title))?;
        let props: IPropertyStore = link.cast()?;
        props.SetValue(&PKEY_Title, &PROPVARIANT::from(title))?;
        props.Commit()?;
        Ok(link)
    }
}

fn arguments(link: &IShellLinkW) -> Result<String> {
    let mut buffer = [0u16; 256];
    // SAFETY: the binding passes the length of this initialized buffer.
    unsafe { link.GetArguments(&mut buffer)? };
    let end = buffer.iter().position(|v| *v == 0).unwrap_or(buffer.len());
    Ok(String::from_utf16_lossy(&buffer[..end]))
}

fn group() -> Result<IObjectCollection> {
    unsafe { CoCreateInstance(&EnumerableObjectCollection, None::<&IUnknown>, CLSCTX_INPROC_SERVER) }
}

pub(super) fn publish(category: &str, games: &[Game], excluded: &mut BTreeSet<u32>) -> Result<usize> {
    let exe = std::env::current_exe().map_err(|_| windows::core::Error::from_hresult(E_FAIL))?;
    // SAFETY: all COM interfaces are created, used and dropped on the
    // same initialized thread. Every open list is committed or aborted.
    unsafe {
        let list: ICustomDestinationList = CoCreateInstance(&DestinationList, None::<&IUnknown>, CLSCTX_INPROC_SERVER)?;
        let mut slots = 0;
        let removed: IObjectArray = list.BeginList(&mut slots)?;
        let result = (|| {
            for index in 0..removed.GetCount()? {
                if let Ok(link) = removed.GetAt::<IShellLinkW>(index)
                    && let Ok(arg) = arguments(&link)
                    && let Some(id) = crate::links::recent_game(&arg) {
                    excluded.insert(id);
                }
            }
            let recent = group()?;
            let mut count = 0;
            for game in games.iter().filter(|g| !excluded.contains(&g.id)).take(slots as usize) {
                let arg = format!("--play-recent={}", game.id);
                let icon = game.icon.as_deref().or(game.exe_icon.as_deref());
                let link = shortcut(&exe, &game.name, &arg, icon)?;
                recent.AddObject(&link)?;
                count += 1;
            }
            if count > 0 {
                let items: IObjectArray = recent.cast()?;
                if let Err(e) = list.AppendCategory(&HSTRING::from(category), &items) {
                    if e.code() != E_ACCESSDENIED { return Err(e); }
                    // Windows privacy settings disable personalized categories.
                    // Publish only the two non-personal actions below.
                    tracing::info!("Windows disabled recent items in Jump Lists");
                    count = 0;
                }
            }
            let tasks = group()?;
            for (name, action) in [(i18n::t!("Library"), "steam://open/library"), (i18n::t!("Downloads"), "steam://open/downloads")] {
                tasks.AddObject(&shortcut(&exe, name, action, None)?)?;
            }
            let items: IObjectArray = tasks.cast()?;
            list.AddUserTasks(&items)?;
            list.CommitList()?;
            Ok(count)
        })();
        if result.is_err() { let _ = list.AbortList(); }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use windows::core::BSTR;

    #[test]
    fn native_game_shortcut_roundtrips_unicode_and_launch_request() {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
            {
                let link = shortcut(&std::env::current_exe().unwrap(), "Étoiles & îles", "--play-recent=452", None).unwrap();
                assert_eq!(crate::links::recent_game(&arguments(&link).unwrap()), Some(452));
                let props: IPropertyStore = link.cast().unwrap();
                let title = props.GetValue(&PKEY_Title).unwrap();
                assert_eq!(BSTR::try_from(&title).unwrap().to_string(), "Étoiles & îles");
            }
            CoUninitialize();
        }
    }
}
