//! Being asked to stop while the command runs: it's the command that stops, and
//! this ends with it.

use std::process::Child;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

static ASKED: AtomicBool = AtomicBool::new(false);

/// The signal that the command has to be sent, zero for none.
static TO_SEND: AtomicI32 = AtomicI32::new(0);

/// Whether anyone asked for a stop since [`catch`].
pub fn asked() -> bool {
    ASKED.load(Ordering::Relaxed)
}

extern "C" fn stop(signal: libc::c_int, info: *mut libc::siginfo_t, _: *mut libc::c_void) {
    ASKED.store(true, Ordering::Relaxed);
    // A terminal's Ctrl-C reaches the command by itself, and a second one often
    // means to stop at once. What another process sends may reach only this one.
    // SAFETY: the system hands it over, since `SA_SIGINFO` asks for it.
    if unsafe { (*info).si_code } != libc::SI_KERNEL {
        TO_SEND.store(signal, Ordering::Relaxed);
    }
}

/// Makes what would end this process only be noted. The command isn't affected.
pub fn catch() {
    let handler = stop as extern "C" fn(libc::c_int, *mut libc::siginfo_t, *mut libc::c_void);
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT] {
        // SAFETY: both structs are plain data, for which zeros are valid, and all
        // the handler does is store to atomics.
        unsafe {
            let mut before: libc::sigaction = std::mem::zeroed();
            libc::sigaction(signal, ptr::null(), &mut before);
            // As `nohup` has it, for the command too.
            if before.sa_sigaction == libc::SIG_IGN {
                continue;
            }

            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = handler as libc::sighandler_t;
            action.sa_flags = libc::SA_SIGINFO | libc::SA_RESTART;
            libc::sigaction(signal, &action, ptr::null_mut());
        }
    }
}

/// Sends the command what only this process was sent. It must not have been waited
/// for yet: its id could be another's.
pub fn pass_on(command: &Child) {
    let signal = TO_SEND.swap(0, Ordering::Relaxed);
    if signal != 0 {
        // SAFETY: it takes any numbers.
        unsafe { libc::kill(command.id() as libc::pid_t, signal) };
    }
}
