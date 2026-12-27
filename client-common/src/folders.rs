use std::path::{Path, PathBuf};
use windows::{
    Storage::{
        AccessCache::StorageApplicationPermissions,
        CreationCollisionOption, FileAccessMode, NameCollisionOption,
        Pickers::{FolderPicker, PickerLocationId},
        StorageDeleteOption, StorageFile, StorageFolder,
        Streams::DataWriter,
    },
    System::Launcher,
    Win32::{
        Foundation::{E_ABORT, E_FAIL, HWND},
        System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
        UI::{
            Shell::{
                IInitializeWithWindow, ILFree, SHOpenFolderAndSelectItems, SHParseDisplayName,
                ShellExecuteW,
            },
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    },
    core::{AgileReference, Error, HSTRING, Interface, PCWSTR, Result, w},
};

// Keep the folder selected by the user, including its Windows access grant.
// A path alone does not convey this grant on restricted Windows profiles.
pub type Grant = AgileReference<StorageFolder>;

// COM must stay initialized until the last picked folder is dropped.
// The guard must be dropped on the same thread that created it.
pub struct Apartment(std::marker::PhantomData<*mut ()>);
impl Apartment {
    pub fn init() -> Result<Self> {
        unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
        Ok(Self(std::marker::PhantomData))
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() }
    }
}

fn resolve(path: &Path, grant: Option<&Grant>) -> Result<StorageFolder> {
    if let Some(grant) = grant {
        let folder = grant.resolve()?;
        if Path::new(&folder.Path()?.to_os_string()) == path {
            return Ok(folder);
        }
    }
    if let Ok(list) = StorageApplicationPermissions::FutureAccessList() {
        let key = HSTRING::from("oneToOneReceive");
        if list.ContainsItem(&key).unwrap_or(false)
            && let Ok(folder) = list.GetFolderAsync(&key).and_then(|op| op.join())
            && Path::new(&folder.Path()?.to_os_string()) == path
        {
            return Ok(folder);
        }
    }
    StorageFolder::GetFolderFromPathAsync(&HSTRING::from(path))?.join()
}

pub fn pick_console() -> std::result::Result<Option<(PathBuf, Grant)>, String> {
    use windows::Win32::UI::WindowsAndMessaging::*;
    // Windows Terminal uses a hidden pseudoconsole. Give the modal picker
    // its own visible owner and pump that window's messages until it closes.
    struct Owner(HWND);
    impl Drop for Owner {
        fn drop(&mut self) {
            unsafe { let _ = DestroyWindow(self.0); }
        }
    }
    let owner = Owner(unsafe {
        CreateWindowExW(
            Default::default(), w!("STATIC"), w!("文件快传 · 选择接收目录"),
            WS_CAPTION | WS_VISIBLE,
            (GetSystemMetrics(SM_CXSCREEN) - 360) / 2,
            (GetSystemMetrics(SM_CYSCREEN) - 80) / 2,
            360, 80, None, None, None, None,
        )
    }.map_err(|e| format!("无法创建选择窗口（{e}），请按 D 输入可写目录"))?);
    unsafe { let _ = SetForegroundWindow(owner.0); }
    let handle = owner.0.0 as isize;
    let worker = std::thread::spawn(move || pick(handle));
    while !worker.is_finished() {
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
    worker.join().map_err(|_| "文件夹选择器意外退出")?
        .map_err(|e| format!("无法打开 Windows 文件夹选择器（{e}），请按 D 输入可写目录"))
}

pub fn pick(hwnd: isize) -> Result<Option<(PathBuf, Grant)>> {
    let _apt = Apartment::init()?;
    let picker = FolderPicker::new()?;
    let owner: IInitializeWithWindow = picker.cast()?;
    // The host window (Tauri or console) is only borrowed.
    unsafe { owner.Initialize(HWND(hwnd as *mut _))? };
    let _ = picker.SetSuggestedStartLocation(PickerLocationId::Downloads);
    picker.FileTypeFilter()?.Append(&HSTRING::from("*"))?;
    picker.SetCommitButtonText(&HSTRING::from("选择此文件夹"))?;
    match picker.PickSingleFolderAsync()?.join() {
        Ok(folder) => Ok(Some((
            PathBuf::from(folder.Path()?.to_os_string()),
            Grant::new(&folder)?,
        ))),
        Err(e)
            if e.code() == Error::empty().code()
                || e.code() == E_ABORT
                || e.code().0 as u32 == 0x800704c7 =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

pub fn check(path: &Path, grant: Option<&Grant>) -> Result<Grant> {
    let _apt = Apartment::init()?;
    let folder = resolve(path, grant)?;
    let file = folder
        .CreateFileAsync(
            &HSTRING::from("one-to-one-write-test.tmp"),
            CreationCollisionOption::GenerateUniqueName,
        )?
        .join()?;
    file.DeleteAsync(StorageDeleteOption::PermanentDelete)?
        .join()?;
    Grant::new(&folder)
}

pub fn remember(grant: &Grant) -> Result<()> {
    let _apt = Apartment::init()?;
    StorageApplicationPermissions::FutureAccessList()?
        .AddOrReplaceOverloadDefaultMetadata(&HSTRING::from("oneToOneReceive"), &grant.resolve()?)
}

// The picker authorizes the destination, not the source. Read the verified
// part with Rust and only use the granted Windows stream for output.
fn copy_to_stream(part: &Path, file: &StorageFile) -> Result<()> {
    use std::io::Read;
    let mut input = std::fs::File::open(part)?;
    let stream = file.OpenAsync(FileAccessMode::ReadWrite)?.join()?;
    let output = stream.GetOutputStreamAt(0)?;
    let writer = DataWriter::CreateDataWriter(&output)?;
    let mut buf = vec![0; 1024 * 1024];
    loop {
        let size = input.read(&mut buf)?;
        if size == 0 {
            break;
        }
        writer.WriteBytes(&buf[..size])?;
        if writer.StoreAsync()?.join()? as usize != size {
            return Err(E_FAIL.into());
        }
    }
    if !writer.FlushAsync()?.join()? {
        return Err(E_FAIL.into());
    }
    writer.Close()?;
    stream.Close()
}

pub fn export(part: &Path, grant: &Grant, name: &str) -> Result<String> {
    let _apt = Apartment::init()?;
    let folder = grant.resolve()?;
    let file = folder
        .CreateFileAsync(
            &HSTRING::from("one-to-one.part"),
            CreationCollisionOption::GenerateUniqueName,
        )?
        .join()?;
    let result = copy_to_stream(part, &file).and_then(|()| {
        file.RenameAsync(
            &HSTRING::from(name),
            NameCollisionOption::GenerateUniqueName,
        )?
        .join()
    });
    if let Err(error) = result {
        let _ = file
            .DeleteAsync(StorageDeleteOption::PermanentDelete)
            .and_then(|op| op.join());
        return Err(error);
    }
    Ok(file.Name()?.to_string_lossy())
}

pub fn open(path: &Path, grant: Option<&Grant>) -> std::result::Result<(), String> {
    let _apt = Apartment::init().map_err(|e| e.to_string())?;
    if !path.is_absolute() {
        return Err(format!("找不到文件夹「{}」", path.display()));
    }
    let launch =
        resolve(path, grant).and_then(|folder| Launcher::LaunchFolderAsync(&folder)?.join());
    if matches!(launch, Ok(true)) {
        return Ok(());
    }
    let name = HSTRING::from(path);
    if !path.is_dir() {
        return Err("该文件夹已移动或无权访问，请复制路径检查。".into());
    }
    // Ask the running shell first. Release the item list allocated by the shell.
    unsafe {
        let mut pidl = std::ptr::null_mut();
        if SHParseDisplayName(PCWSTR(name.as_ptr()), None, &mut pidl, 0, None).is_ok()
            && !pidl.is_null()
        {
            let opened = SHOpenFolderAndSelectItems(pidl, None, 0);
            ILFree(Some(pidl));
            if opened.is_ok() {
                return Ok(());
            }
        }
    }
    // ShellExecute reports failures as values <= 32. Pass the directory as
    // a Unicode filename, never as the command line of a child process.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(name.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize > 32 {
        return Ok(());
    }
    Err(format!(
        "无法打开文件夹（系统错误 {}），请复制路径到资源管理器。",
        result.0 as isize
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires an OS-authorized Windows Storage folder in the test directory"]
    fn windows_storage_export() {
        let dir = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let target = dir.path().join("自选 文件夹");
        std::fs::create_dir(&target).unwrap();
        let file = dir.path().join("0.part");
        std::fs::write(&file, b"test").unwrap();
        let grant = check(&target, None).unwrap();
        for _ in 0..2 {
            let actual = export(&file, &grant, "报告.txt").unwrap();
            assert_eq!(std::fs::read(target.join(actual)).unwrap(), b"test");
        }
        assert_eq!(target.read_dir().unwrap().count(), 2);
    }
}
