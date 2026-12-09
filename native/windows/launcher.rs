//! Launch the engine with only its announcement pipe and NUL handles inherited.
//! Command::spawn inherits every inheritable handle on stable Rust, including
//! redirected CLI stdout/stderr; those extra writers keep callers waiting for EOF.
use std::{
    ffi::OsString,
    fs::OpenOptions,
    io::{self, PipeReader},
    mem::{size_of, size_of_val},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
};
use windows::{
    core::{PCWSTR, PWSTR},
    Win32::{
        Foundation::{SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT},
        System::Threading::{
            CreateProcessW, DeleteProcThreadAttributeList, InitializeProcThreadAttributeList,
            UpdateProcThreadAttribute, CREATE_NO_WINDOW, EXTENDED_STARTUPINFO_PRESENT,
            LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
            STARTF_USESTDHANDLES, STARTUPINFOEXW,
        },
    },
};

struct Attributes<'a> {
    storage: Vec<usize>,
    // Windows keeps a pointer to the handle array until the list is deleted.
    _handles: &'a [HANDLE],
}
impl<'a> Attributes<'a> {
    fn new(handles: &'a [HANDLE]) -> windows::core::Result<Self> {
        let mut bytes = 0;
        unsafe {
            let _ = InitializeProcThreadAttributeList(None, 1, None, &mut bytes);
        }
        let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        let pointer = LPPROC_THREAD_ATTRIBUTE_LIST(storage.as_mut_ptr().cast());
        unsafe {
            InitializeProcThreadAttributeList(Some(pointer), 1, None, &mut bytes)?;
        }
        let mut list = Self {
            storage,
            _handles: handles,
        };
        unsafe {
            UpdateProcThreadAttribute(
                list.pointer(),
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                Some(handles.as_ptr().cast()),
                size_of_val(handles),
                None,
                None,
            )?;
        }
        Ok(list)
    }
    fn pointer(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        LPPROC_THREAD_ATTRIBUTE_LIST(self.storage.as_mut_ptr().cast())
    }
}
impl Drop for Attributes<'_> {
    fn drop(&mut self) {
        unsafe {
            DeleteProcThreadAttributeList(self.pointer());
        }
    }
}

pub(super) fn spawn(executable: &Path, store: &Path, publish: bool) -> Result<PipeReader, String> {
    // Windows filenames cannot contain quotes; both quoted arguments end in files.
    let mut command = OsString::from("\"");
    command.push(executable);
    command.push("\" engine serve --announce --config \"");
    command.push(store);
    command.push("\"");
    if !publish {
        command.push(" --no-virtual-devices");
    }
    let mut command: Vec<u16> = command.encode_wide().chain(Some(0)).collect();
    let application: Vec<u16> = executable
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    let (reader, writer) = io::pipe().map_err(|e| e.to_string())?;
    let null = OpenOptions::new()
        .read(true)
        .write(true)
        .open("NUL")
        .map_err(|e| e.to_string())?;
    let handles = [HANDLE(writer.as_raw_handle()), HANDLE(null.as_raw_handle())];
    for handle in handles {
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT) }
            .map_err(|e| e.to_string())?;
    }
    let mut attributes = Attributes::new(&handles).map_err(|e| e.to_string())?;
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = handles[1];
    startup.StartupInfo.hStdOutput = handles[0];
    startup.StartupInfo.hStdError = handles[1];
    startup.lpAttributeList = attributes.pointer();
    let mut process = PROCESS_INFORMATION::default();
    unsafe {
        CreateProcessW(
            PCWSTR(application.as_ptr()),
            Some(PWSTR(command.as_mut_ptr())),
            None,
            None,
            true,
            CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT,
            None,
            PCWSTR::null(),
            &startup.StartupInfo,
            &mut process,
        )
    }
    .map_err(|e| e.to_string())?;
    // Windows needs no wait/reaper: closing these handles leaves the engine running.
    let _process = unsafe { OwnedHandle::from_raw_handle(process.hProcess.0) };
    let _thread = unsafe { OwnedHandle::from_raw_handle(process.hThread.0) };
    Ok(reader)
}
