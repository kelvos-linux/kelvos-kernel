#![no_std]
#![no_main]

use kelvos_sdk::{
    abi::{Handle, Message},
    calls, entry,
};
use kelvos_user::{FIRST_HANDLE, partner};

entry!(main);

const FOREVER: u64 = u64::MAX;

fn main(job: u64) -> u32 {
    match job {
        partner::ECHO => echo(),
        partner::CALL => {
            let _ = calls::ipc_call(FIRST_HANDLE, &mut Message::EMPTY.clone(), FOREVER);
            1
        }
        partner::EXIT_WITH_CALL => {
            calls::ipc_receive(FIRST_HANDLE, FOREVER).unwrap();
            0
        }
        partner::KEEP_CALLING => loop {
            let mut message = Message::EMPTY;
            if calls::ipc_call(FIRST_HANDLE, &mut message, FOREVER).is_err() {
                return 0;
            }
        },
        partner::USE_HANDLE => {
            while calls::notification_signal(FIRST_HANDLE, 1) == Ok(()) {}
            let error = calls::notification_signal(FIRST_HANDLE, 1).unwrap_err();
            assert_eq!(calls::handle_close(FIRST_HANDLE), Err(error));
            -(error as i64) as u32
        }
        partner::CRASH => {
            calls::ipc_receive(FIRST_HANDLE, FOREVER).unwrap();
            unsafe { (0x800 as *mut u64).write_volatile(1) };
            1
        }
        _ => 2,
    }
}

fn echo() -> u32 {
    loop {
        let Ok(message) = calls::ipc_receive(FIRST_HANDLE, FOREVER) else {
            return 1;
        };
        let answer = Message {
            badge: 0,
            reply: Handle::INVALID,
            ..message
        };
        let _ = calls::ipc_reply(message.reply, &answer);
        if message.data[63] == partner::LAST {
            return 0;
        }
    }
}
