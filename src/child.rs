//! Helper programs that must not outlive Vitrine, not even after a crash.

use std::{
    io,
    process::{Child, Command},
};

pub fn spawn(command: &mut Command) -> io::Result<Child> {
    system::prepare(command);
    let child = command.spawn()?;
    system::adopt(&child);
    Ok(child)
}

pub use system::ask_to_end;

#[cfg(unix)]
mod system {
    use std::{
        io,
        os::unix::process::CommandExt,
        process::{Child, Command},
    };

    pub fn prepare(command: &mut Command) {
        // SAFETY: prctl is async-signal-safe and touches no memory of ours.
        unsafe { command.pre_exec(end_with_parent) };
    }

    fn end_with_parent() -> io::Result<()> {
        match unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) } {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    }

    pub fn adopt(_: &Child) {}

    /// Child::kill gives no time to save anything, this does.
    pub fn ask_to_end(child: &mut Child) {
        // SAFETY: the child was not waited for yet, so the id still belongs to it.
        unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
    }
}

#[cfg(windows)]
mod system {
    use std::{
        os::windows::{io::AsRawHandle, process::CommandExt},
        process::{Child, Command},
        ptr,
        sync::LazyLock,
    };

    use windows_sys::Win32::System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        },
        Threading::CREATE_NO_WINDOW,
    };

    /// Windows ends everything in the job once our handle is gone. Kept as a number to be shareable.
    static JOB: LazyLock<usize> = LazyLock::new(|| {
        // SAFETY: the information is a plain struct of the size that is passed along.
        unsafe {
            let job = CreateJobObjectW(ptr::null(), ptr::null());
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                ptr::from_ref(&limits).cast(),
                size_of_val(&limits) as u32,
            );
            job as usize
        }
    });

    pub fn prepare(command: &mut Command) {
        command.creation_flags(CREATE_NO_WINDOW);
    }

    pub fn adopt(child: &Child) {
        // SAFETY: both handles are valid, a failure only means the helper may stay behind.
        unsafe { AssignProcessToJobObject(*JOB as _, child.as_raw_handle() as _) };
    }

    /// A program without a window cannot be asked on Windows.
    pub fn ask_to_end(child: &mut Child) {
        let _ = child.kill();
    }
}
