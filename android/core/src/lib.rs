//! The printing core of the mobile capsule.
//!
//! This library is the same encoder that sends pages to the LBP-810 on the
//! desktop: it takes a raster, turns it into the printer's own CAPT 1 stream and
//! writes it to the print server. Kept in Rust so both the Windows program and
//! the phone use one implementation instead of two drifting copies.

mod qpdl;
use qpdl as capt;
mod detect;

use jni::objects::{JByteArray, JClass, JObject, JString};
use jni::sys::{jboolean, jfloatArray, jint, jstring};
use jni::JNIEnv;

/// A first hand-shake: proves the library is linked and callable from Kotlin.
#[no_mangle]
pub extern "system" fn Java_ru_necromant_print_Core_nativeHello<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let text = concat!("necro-core ", env!("CARGO_PKG_VERSION"));
    match env.new_string(text) {
        Ok(value) => value.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

/// Whether a CAPT printer answers through the router.
#[no_mangle]
pub extern "system" fn Java_ru_necromant_print_Core_nativePresent<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    host: JString<'local>,
    port: jint,
) -> jboolean {
    let host: String = match env.get_string(&host) {
        Ok(value) => value.into(),
        Err(_) => return 0,
    };
    if capt::present(&host, port.clamp(1, 65535) as u16) {
        1
    } else {
        0
    }
}

/// What the printer says about itself: model, firmware, block size. Empty when
/// it does not answer.
#[no_mangle]
pub extern "system" fn Java_ru_necromant_print_Core_nativeInfo<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    host: JString<'local>,
    port: jint,
) -> jstring {
    let host: String = match env.get_string(&host) {
        Ok(value) => value.into(),
        Err(_) => return answer(&mut env, ""),
    };
    match capt::printer_info(&host, port.clamp(1, 65535) as u16) {
        Ok(text) => answer(&mut env, &text),
        Err(_) => answer(&mut env, ""),
    }
}

/// Find the sheet in a greyscale photo: eight floats `x0,y0,…,x3,y3` in picture
/// fractions, clockwise from the top-left corner; an empty array when nothing
/// was found.
#[no_mangle]
pub extern "system" fn Java_ru_necromant_print_Core_nativeDetectCorners<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    width: jint,
    height: jint,
    gray: JByteArray<'local>,
) -> jfloatArray {
    let pixels = match env.convert_byte_array(&gray) {
        Ok(value) => value,
        Err(_) => return empty_floats(&mut env),
    };
    let Some(corners) =
        detect::detect_document(width.max(1) as u32, height.max(1) as u32, &pixels)
    else {
        return empty_floats(&mut env);
    };
    match env.new_float_array(8) {
        Ok(array) => {
            let _ = env.set_float_array_region(&array, 0, &corners);
            array.into_raw()
        }
        Err(_) => std::ptr::null_mut(),
    }
}

fn empty_floats(env: &mut JNIEnv<'_>) -> jfloatArray {
    match env.new_float_array(0) {
        Ok(array) => array.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

/// Send one rendered page to the printer. Empty answer means the sheet went
/// out; anything else is a message for the person instead.
#[no_mangle]
pub extern "system" fn Java_ru_necromant_print_Core_nativePrint<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    host: JString<'local>,
    port: jint,
    gray: JByteArray<'local>,
    width: jint,
    height: jint,
    quality: JString<'local>,
) -> jstring {
    let host: String = match env.get_string(&host) {
        Ok(value) => value.into(),
        Err(_) => return answer(&mut env, "адрес принтера не читается"),
    };
    let quality: String = match env.get_string(&quality) {
        Ok(value) => value.into(),
        Err(_) => "text".to_string(),
    };
    let pixels = match env.convert_byte_array(&gray) {
        Ok(value) => value,
        Err(_) => return answer(&mut env, "страница не отрисована"),
    };
    let port = port.clamp(1, 65535) as u16;
    let result = capt::print_page(
        &host,
        port,
        &pixels,
        width.max(1) as u32,
        height.max(1) as u32,
        capt::Quality::from_name(&quality),
    );
    match result {
        Ok(()) => answer(&mut env, ""),
        Err(text) => answer(&mut env, &text),
    }
}

/// One printing session: a document is a single job for the printer, so the
/// connection and the claimed unit have to live across pages. The phone prints
/// one document at a time, so a single slot is enough.
static SESSION: std::sync::Mutex<Option<(String, capt::Printer)>> = std::sync::Mutex::new(None);

/// The phone's USB session: a Kotlin object with `write(ByteArray): Int` and
/// `read(Int): ByteArray`. The protocol stays in Rust; only the pipe differs.
static USB_JVM: std::sync::Mutex<Option<std::sync::Arc<jni::JavaVM>>> =
    std::sync::Mutex::new(None);
static USB_SESSION: std::sync::Mutex<Option<jni::objects::GlobalRef>> =
    std::sync::Mutex::new(None);

/// Send bytes out over the cable. Called from the CAPT engine.
pub fn usb_write(data: &[u8]) -> Result<(), String> {
    let jvm = USB_JVM
        .lock()
        .ok()
        .and_then(|slot| slot.as_ref().cloned())
        .ok_or_else(|| "Кабель не открыт.".to_string())?;
    let session = USB_SESSION
        .lock()
        .ok()
        .and_then(|slot| slot.as_ref().cloned())
        .ok_or_else(|| "Кабель не открыт.".to_string())?;
    let mut env = jvm
        .attach_current_thread()
        .map_err(|e| format!("Поток не подключился к Java: {e}"))?;
    let array = env
        .byte_array_from_slice(data)
        .map_err(|e| format!("Пакет не передан: {e}"))?;
    let written = env
        .call_method(session.as_obj(), "write", "([B)I", &[(&array).into()])
        .and_then(|value| value.i())
        .map_err(|e| format!("Кабель не принял данные: {e}"))?;
    if written < 0 {
        return Err("Кабель не принял данные: принтер не отвечает.".into());
    }
    Ok(())
}

/// Read whatever the printer sent back, waiting up to `ms`.
pub fn usb_read(ms: u64) -> Vec<u8> {
    let Some(jvm) = USB_JVM.lock().ok().and_then(|slot| slot.as_ref().cloned()) else {
        return Vec::new();
    };
    let Some(session) = USB_SESSION.lock().ok().and_then(|slot| slot.as_ref().cloned()) else {
        return Vec::new();
    };
    let Ok(mut env) = jvm.attach_current_thread() else {
        return Vec::new();
    };
    let timeout = (ms.min(u32::MAX as u64) as i32).into();
    let Ok(answer) = env.call_method(session.as_obj(), "read", "(I)[B", &[timeout]) else {
        return Vec::new();
    };
    let Ok(array) = answer.l() else {
        return Vec::new();
    };
    let array = jni::objects::JByteArray::from(array);
    env.convert_byte_array(&array).unwrap_or_default()
}

/// Open the cable for one document: the Kotlin side already has the device
/// open, this binds the engine to it.
#[no_mangle]
pub extern "system" fn Java_ru_necromant_print_Core_nativePrintStartUsb<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    session: JObject<'local>,
) -> jstring {
    let vm = match env.get_java_vm() {
        Ok(vm) => vm,
        Err(e) => return answer(&mut env, &format!("Кабель не открыт: {e}")),
    };
    let global = match env.new_global_ref(&session) {
        Ok(value) => value,
        Err(e) => return answer(&mut env, &format!("Кабель не открыт: {e}")),
    };
    if let Ok(mut slot) = USB_JVM.lock() {
        *slot = Some(std::sync::Arc::new(vm));
    }
    if let Ok(mut slot) = USB_SESSION.lock() {
        *slot = Some(global);
    }
    if let Ok(mut slot) = SESSION.lock() {
        // The page path clamps the port to 1, so the key must be usb:1 too:
        // otherwise every page opened a fresh job instead of the document.
        *slot = Some((session_key("usb", 1), capt::Printer::open_usb()));
    }
    answer(&mut env, "")
}

/// Release the cable after the document (or a failure).
#[no_mangle]
pub extern "system" fn Java_ru_necromant_print_Core_nativePrintEndUsb<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    if let Ok(mut slot) = SESSION.lock() {
        *slot = None;
    }
    if let Ok(mut slot) = USB_SESSION.lock() {
        *slot = None;
    }
    answer(&mut env, "")
}

/// Where the engine writes its exchange journal, set once from Kotlin. Without
/// it the phone fails silently, which is how three builds were tested blind.
static LOG: std::sync::Mutex<Option<std::path::PathBuf>> = std::sync::Mutex::new(None);

/// Append one line to the journal (no-op when no path was given).
pub fn log_line(text: &str) {
    let path = match LOG.lock() {
        Ok(slot) => slot.clone(),
        Err(_) => None,
    };
    let Some(path) = path else { return };
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{stamp} {text}");
    }
}

#[no_mangle]
pub extern "system" fn Java_ru_necromant_print_Core_nativeSetLog<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    path: JString<'local>,
) -> jstring {
    let path: String = match env.get_string(&path) {
        Ok(value) => value.into(),
        Err(_) => return answer(&mut env, "путь журнала не читается"),
    };
    if let Ok(mut slot) = LOG.lock() {
        *slot = Some(std::path::PathBuf::from(path));
    }
    answer(&mut env, "")
}

fn session_key(host: &str, port: u16) -> String {
    format!("{}:{}", host.trim(), port)
}

/// Open the printer for one document. An empty answer means the job may start.
#[no_mangle]
pub extern "system" fn Java_ru_necromant_print_Core_nativePrintStart<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    host: JString<'local>,
    port: jint,
) -> jstring {
    let host: String = match env.get_string(&host) {
        Ok(value) => value.into(),
        Err(_) => return answer(&mut env, "адрес принтера не читается"),
    };
    let port = port.clamp(1, 65535) as u16;
    match capt::Printer::open_net(&host, port) {
        Ok(printer) => {
            if let Ok(mut slot) = SESSION.lock() {
                *slot = Some((session_key(&host, port), printer));
            }
            answer(&mut env, "")
        }
        Err(e) => answer(&mut env, &e),
    }
}

/// Print one page in the open session. `last` says this page closes the
/// document: the unit is released and the sheet is waited for.
#[no_mangle]
pub extern "system" fn Java_ru_necromant_print_Core_nativePrintPage<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    host: JString<'local>,
    port: jint,
    gray: JByteArray<'local>,
    width: jint,
    height: jint,
    quality: JString<'local>,
    last: jboolean,
) -> jstring {
    let host: String = match env.get_string(&host) {
        Ok(value) => value.into(),
        Err(_) => return answer(&mut env, "адрес принтера не читается"),
    };
    let quality: String = match env.get_string(&quality) {
        Ok(value) => value.into(),
        Err(_) => "text".to_string(),
    };
    let pixels = match env.convert_byte_array(&gray) {
        Ok(value) => value,
        Err(_) => return answer(&mut env, "страница не отрисована"),
    };
    let port = port.clamp(1, 65535) as u16;
    let final_sheet = last != 0;
    let key = session_key(&host, port);
    let mut slot = match SESSION.lock() {
        Ok(slot) => slot,
        Err(_) => return answer(&mut env, "печать уже идёт"),
    };
    // A page closes its job by default, so the next page opens a fresh
    // connection; the shared session is only needed for one job per document.
    let mut printer = match slot.take() {
        Some((stored, printer)) if stored == key => printer,
        _ => {
            if host.trim() == "usb" {
                capt::Printer::open_usb()
            } else {
                match capt::Printer::open_net(&host, port) {
                    Ok(printer) => printer,
                    Err(e) => return answer(&mut env, &e),
                }
            }
        }
    };
    let result = capt::print_page_with(
        &mut printer,
        &pixels,
        width.max(1) as u32,
        height.max(1) as u32,
        capt::Quality::from_name(&quality),
        final_sheet,
    );
    match result {
        Ok(()) => {
            if !final_sheet {
                *slot = Some((key, printer));
            }
            answer(&mut env, "")
        }
        Err(text) => answer(&mut env, &text),
    }
}

/// Close the session if the job was cancelled or failed.
#[no_mangle]
pub extern "system" fn Java_ru_necromant_print_Core_nativePrintEnd<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    _host: JString<'local>,
    _port: jint,
) -> jstring {
    if let Ok(mut slot) = SESSION.lock() {
        *slot = None;
    }
    answer(&mut env, "")
}

fn answer(env: &mut JNIEnv<'_>, text: &str) -> jstring {
    match env.new_string(text) {
        Ok(value) => value.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

/// The models the shared table knows, one per line as `name|protocol|state`.
/// The settings screen prints them, so it is obvious which printers count as
/// supported and which are only detected.
#[no_mangle]
pub extern "system" fn Java_ru_necromant_print_Core_nativeModels<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let text = capt_devices::DEVICES
        .iter()
        .map(|device| {
            format!(
                "{}|{}|{}",
                device.name,
                device.protocol.label(),
                if device.ready() { "ready" } else { "planned" }
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    match env.new_string(text) {
        Ok(value) => value.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}
