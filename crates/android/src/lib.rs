//! JNI bridge. Commands go in and events come out as JSON, the same as on the desktop.

use jni::{
    objects::{GlobalRef, JByteBuffer, JObject, JString, JValue},
    sys::{jboolean, jint, JNI_FALSE, JNI_TRUE},
    JNIEnv, JavaVM,
};
use pairova_core::{start, Command, Config, Event, Handle, Kind, PORT};
use std::sync::Mutex;

static CORE: Mutex<Option<Handle>> = Mutex::new(None);

fn string(env: &mut JNIEnv, s: &JString) -> String {
    env.get_string(s).map(Into::into).unwrap_or_default()
}

fn deliver(vm: &JavaVM, target: &GlobalRef, e: &Event) {
    let Ok(text) = serde_json::to_string(e) else { return };
    let Ok(mut env) = vm.attach_current_thread_as_daemon() else { return };
    // This thread never returns to Java, so local references must be released by hand.
    let _ = env.with_local_frame(4, |env| -> jni::errors::Result<()> {
        let s = JObject::from(env.new_string(text)?);
        env.call_method(target, "onEvent", "(Ljava/lang/String;)V", &[JValue::Object(&s)])?;
        Ok(())
    });
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_xdsorite_pairova_Core_nativeStart<'a>(
    mut env: JNIEnv<'a>,
    target: JObject<'a>, // the Kotlin `Core` object
    dir: JString<'a>,
    downloads: JString<'a>,
    name: JString<'a>,
) -> jboolean {
    let mut core = CORE.lock().unwrap();
    if core.is_some() {
        return JNI_TRUE;
    }
    let cfg = Config {
        dir: string(&mut env, &dir).into(),
        downloads: string(&mut env, &downloads).into(),
        name: string(&mut env, &name),
        kind: Kind::Android,
        port: PORT,
    };
    let (Ok(vm), Ok(target)) = (env.get_java_vm(), env.new_global_ref(target)) else { return JNI_FALSE };
    match start(cfg, move |e| deliver(&vm, &target, &e)) {
        Ok(h) => {
            *core = Some(h);
            JNI_TRUE
        }
        Err(_) => JNI_FALSE,
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_xdsorite_pairova_Core_nativeSend<'a>(mut env: JNIEnv<'a>, _: JObject<'a>, json: JString<'a>) {
    let text = string(&mut env, &json);
    if let (Ok(c), Some(core)) = (serde_json::from_str::<Command>(&text), CORE.lock().unwrap().as_ref()) {
        core.send(c);
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_xdsorite_pairova_Core_nativeStop<'a>(_: JNIEnv<'a>, _: JObject<'a>) {
    CORE.lock().unwrap().take();
}

#[no_mangle]
pub extern "system" fn Java_io_github_xdsorite_pairova_Core_nativeScreenOpen<'a>(mut env: JNIEnv<'a>, _: JObject<'a>, id: JString<'a>) {
    let id = string(&mut env, &id);
    if let Some(core) = CORE.lock().unwrap().as_ref() {
        core.screen_open(&id);
    }
}

/// `data` is a direct buffer, so the picture goes from the encoder to the core without a Java copy.
#[no_mangle]
pub extern "system" fn Java_io_github_xdsorite_pairova_Core_nativeScreenPush<'a>(
    env: JNIEnv<'a>,
    _: JObject<'a>,
    kind: jint,
    key: jboolean,
    ms: jint,
    data: JByteBuffer<'a>,
    size: jint,
) -> jint {
    const OVER: jint = 3;
    let (Ok(at), Ok(room), Ok(size)) = (env.get_direct_buffer_address(&data), env.get_direct_buffer_capacity(&data), usize::try_from(size)) else { return OVER };
    if at.is_null() || size > room {
        return OVER;
    }
    // Clone the handle so that a slow push never blocks a command.
    let Some(core) = CORE.lock().unwrap().clone() else { return OVER };
    // SAFETY: the buffer holds at least `size` bytes and the caller keeps it until this returns.
    let bytes = unsafe { std::slice::from_raw_parts(at, size) };
    core.screen_push(kind as u8, key != JNI_FALSE, ms as u32, bytes).into()
}

#[no_mangle]
pub extern "system" fn Java_io_github_xdsorite_pairova_Core_nativeScreenClose<'a>(_: JNIEnv<'a>, _: JObject<'a>) {
    if let Some(core) = CORE.lock().unwrap().as_ref() {
        core.screen_close();
    }
}
