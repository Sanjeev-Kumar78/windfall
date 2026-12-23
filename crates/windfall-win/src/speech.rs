//! Spoken replies with Windows SAPI: local, no network, asynchronous.

use crate::wide;
use crossbeam_channel::{unbounded, Sender};
use std::sync::OnceLock;
use windows::core::PCWSTR;
use windows::Win32::Media::Speech::{ISpVoice, SpVoice, SPF_ASYNC, SPF_IS_NOT_XML, SPF_PURGEBEFORESPEAK};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_APARTMENTTHREADED};

enum Msg {
    Say(String),
    Stop,
}

static TX: OnceLock<Sender<Msg>> = OnceLock::new();

fn tx() -> &'static Sender<Msg> {
    TX.get_or_init(|| {
        let (tx, rx) = unbounded::<Msg>();
        std::thread::Builder::new()
            .name("windfall-speech".into())
            .spawn(move || unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                let mut voice: Option<ISpVoice> = CoCreateInstance(&SpVoice, None, CLSCTX_ALL).ok();
                for m in rx {
                    if voice.is_none() {
                        voice = CoCreateInstance(&SpVoice, None, CLSCTX_ALL).ok();
                    }
                    let Some(v) = &voice else { continue };
                    match m {
                        Msg::Say(text) => {
                            let w = wide(&text);
                            // SPF_IS_NOT_XML prevents SAPI XML tag injection from screen text.
                            let _ = v.Speak(PCWSTR(w.as_ptr()), (SPF_ASYNC.0 | SPF_IS_NOT_XML.0) as u32, None);
                        }
                        Msg::Stop => {
                            let empty = wide("");
                            let _ = v.Speak(PCWSTR(empty.as_ptr()), (SPF_ASYNC.0 | SPF_PURGEBEFORESPEAK.0 | SPF_IS_NOT_XML.0) as u32, None);
                        }
                    }
                }
            })
            .expect("speech thread");
        tx
    })
}

pub fn say(text: &str) {
    let _ = tx().send(Msg::Say(text.to_string()));
}

pub fn stop() {
    let _ = tx().send(Msg::Stop);
}
