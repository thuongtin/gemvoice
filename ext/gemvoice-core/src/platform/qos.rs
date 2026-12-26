//! Scheduling class of the threads between a key event and the user.
//!
//! A `std` thread starts in the default QoS class. On a busy Mac such a
//! thread can wait milliseconds for a core after it has been woken. The key
//! listener and the dictation loop each run briefly after a user action, so
//! they ask for the class macOS keeps for that. It grants no privilege and
//! is a public API. The paste thread stays in the default class: its time
//! goes to fixed waits, and raising it showed no consistent gain.

/// Moves the calling thread to the user-interactive class. Returns whether
/// macOS accepted; a refusal leaves the thread as it was, which only costs
/// latency. Threads it spawns do not inherit the class.
pub(crate) fn user_interactive() -> bool {
    // SAFETY: changes only the calling thread's scheduling class.
    unsafe { libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0) == 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" {
        fn qos_class_self() -> u32;
    }

    fn class() -> u32 {
        // SAFETY: reads the calling thread's scheduling class.
        unsafe { qos_class_self() }
    }

    #[test]
    fn raises_this_thread_and_not_the_ones_it_spawns() {
        let spawn = |raise: bool| {
            std::thread::spawn(move || {
                let accepted = raise && user_interactive();
                (accepted, class(), std::thread::spawn(class).join().unwrap())
            })
            .join()
            .unwrap()
        };
        let (_, default, default_child) = spawn(false);
        let (accepted, raised, child) = spawn(true);
        assert!(accepted);
        assert_eq!(raised, libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE as u32);
        assert_ne!(default, raised);
        assert_eq!(child, default_child);
    }
}
