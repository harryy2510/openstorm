// Disposable macOS diagnostic crate. XNU bsd/sys/proc_info.h uses flavor
// 15 for a 64-bit thread ID. Only the two CPU times leave the buffer.
pub fn read() -> [u64; 3] {
    let mut tid = 0;
    let mut info = std::mem::MaybeUninit::<libc::proc_threadinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_threadinfo>() as i32;
    // SAFETY: the calling pthread is live, tid is writable, and the buffer
    // matches PROC_PIDTHREADID64INFO_SIZE. Require a complete result.
    unsafe {
        assert_eq!(libc::pthread_threadid_np(libc::pthread_self(), &mut tid), 0);
        assert!(tid > 0);
        assert_eq!(libc::proc_pidinfo(libc::getpid(), 15, tid, info.as_mut_ptr().cast(), size), size);
        let info = info.assume_init();
        [tid, info.pth_user_time, info.pth_system_time]
    }
}
