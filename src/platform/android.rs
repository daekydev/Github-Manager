//! Android platform calls through JNI. No Java/Kotlin code lives in the app itself.
//!
//! The token is stored in the app's private SharedPreferences file (`MODE_PRIVATE`), which is
//! readable only by this app's Linux UID inside the Android sandbox.

use jni::objects::{JObject, JString, JValue};
use jni::{JNIEnv, JavaVM};

const PREFS_NAME: &str = "github_manager";
const STATE_KEY: &str = "state_v1";
const MODE_PRIVATE: i32 = 0;
const FLAG_ACTIVITY_NEW_TASK: i32 = 0x1000_0000;
const PLATFORM_CLASS: &str = "dev/daeky/githubmanager/Platform";

fn jni_err(context: &str, err: impl std::fmt::Display) -> String {
    format!("{context}: {err}")
}

/// Runs `f` with a JNI env and a local reference to the current Android Activity context.
fn with_context<R>(
    f: impl FnOnce(&mut JNIEnv<'_>, &JObject<'_>) -> Result<R, String>,
) -> Result<R, String> {
    let android_context = ndk_context::android_context();
    let vm = unsafe { JavaVM::from_raw(android_context.vm().cast()) }
        .map_err(|err| jni_err("Android VM bulunamadı", err))?;
    let mut env = vm
        .attach_current_thread()
        .map_err(|err| jni_err("Android iş parçacığı bağlanamadı", err))?;

    // `ndk-context` holds a process-wide reference. Borrow it only long enough to create a
    // local reference, then give the raw pointer back without letting JNI delete it.
    let global = unsafe { JObject::from_raw(android_context.context().cast()) };
    let local = env
        .new_local_ref(&global)
        .map_err(|err| jni_err("Android bağlamı alınamadı", err))?;
    let _ = global.into_raw();

    f(&mut env, &local)
}

fn preferences<'a>(
    env: &mut JNIEnv<'a>,
    context: &JObject<'_>,
) -> Result<JObject<'a>, String> {
    let name = env
        .new_string(PREFS_NAME)
        .map_err(|err| jni_err("Tercih adı oluşturulamadı", err))?;
    let name_obj = JObject::from(name);
    env.call_method(
        context,
        "getSharedPreferences",
        "(Ljava/lang/String;I)Landroid/content/SharedPreferences;",
        &[JValue::Object(&name_obj), JValue::Int(MODE_PRIVATE)],
    )
    .and_then(|value| value.l())
    .map_err(|err| jni_err("Uygulama tercihleri açılamadı", err))
}

pub fn load_state() -> Option<String> {
    let result = with_context(|env, context| {
        let prefs = preferences(env, context)?;
        let key = env
            .new_string(STATE_KEY)
            .map_err(|err| jni_err("Anahtar oluşturulamadı", err))?;
        let empty = env
            .new_string("")
            .map_err(|err| jni_err("Varsayılan değer oluşturulamadı", err))?;
        let key_obj = JObject::from(key);
        let empty_obj = JObject::from(empty);
        let value = env
            .call_method(
                &prefs,
                "getString",
                "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
                &[JValue::Object(&key_obj), JValue::Object(&empty_obj)],
            )
            .and_then(|value| value.l())
            .map_err(|err| jni_err("Kayıtlı durum okunamadı", err))?;
        let text: String = env
            .get_string(&JString::from(value))
            .map_err(|err| jni_err("Kayıtlı durum dönüştürülemedi", err))?
            .into();
        Ok(text)
    });
    match result {
        Ok(text) if !text.is_empty() => Some(text),
        Ok(_) => None,
        Err(err) => {
            log::warn!("load_state failed: {err}");
            None
        }
    }
}

pub fn save_state(value: &str) -> Result<(), String> {
    with_context(|env, context| {
        let prefs = preferences(env, context)?;
        let key = env
            .new_string(STATE_KEY)
            .map_err(|err| jni_err("Anahtar oluşturulamadı", err))?;
        let data = env
            .new_string(value)
            .map_err(|err| jni_err("Durum kodlanamadı", err))?;
        let key_obj = JObject::from(key);
        let data_obj = JObject::from(data);
        let editor = env
            .call_method(&prefs, "edit", "()Landroid/content/SharedPreferences$Editor;", &[])
            .and_then(|value| value.l())
            .map_err(|err| jni_err("Tercih düzenleyicisi açılamadı", err))?;
        env.call_method(
            &editor,
            "putString",
            "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/SharedPreferences$Editor;",
            &[JValue::Object(&key_obj), JValue::Object(&data_obj)],
        )
        .map_err(|err| jni_err("Durum yazılamadı", err))?;
        env.call_method(&editor, "apply", "()V", &[])
            .map_err(|err| jni_err("Durum kaydedilemedi", err))?;
        Ok(())
    })
}

/// Reads text from the Android clipboard. Returns `None` when the clipboard is empty or
/// cannot be read.
pub fn clipboard_get_text() -> Option<String> {
    let result = with_context(|env, context| {
        let value = env
            .call_static_method(
                PLATFORM_CLASS,
                "getClipboard",
                "(Landroid/content/Context;)Ljava/lang/String;",
                &[JValue::Object(context)],
            )
            .map_err(|err| jni_err("Pano okunamadı", err))?;
        let obj = value
            .l()
            .map_err(|err| jni_err("Pano sonucu alınamadı", err))?;
        if env.is_same_object(&obj, JObject::null()).unwrap_or(false) {
            return Ok(String::new());
        }
        let text: String = env
            .get_string(&JString::from(obj))
            .map_err(|err| jni_err("Pano metni dönüştürülemedi", err))?
            .into();
        Ok(text)
    });
    match result {
        Ok(text) if !text.is_empty() => Some(text),
        Ok(_) => None,
        Err(err) => {
            log::warn!("clipboard_get_text failed: {err}");
            None
        }
    }
}

/// Copies text to the Android clipboard so the user can paste it in other apps.
pub fn clipboard_set_text(text: &str) -> Result<(), String> {
    with_context(|env, context| {
        let java_text = env
            .new_string(text)
            .map_err(|err| jni_err("Pano metni kodlanamadı", err))?;
        let java_text_obj = JObject::from(java_text);
        env.call_static_method(
            PLATFORM_CLASS,
            "setClipboard",
            "(Landroid/content/Context;Ljava/lang/String;)V",
            &[JValue::Object(context), JValue::Object(&java_text_obj)],
        )
        .map_err(|err| jni_err("Pano metni kopyalanamadı", err))?;
        Ok(())
    })
}

/// Starts the foreground service so the publish job keeps running while the app is in the
/// background, and shows the ongoing progress notification.
pub fn start_background_sync(text: &str) -> Result<(), String> {
    with_context(|env, context| {
        let java_text = env
            .new_string(text)
            .map_err(|err| jni_err("Bildirim metni kodlanamadı", err))?;
        let java_text_obj = JObject::from(java_text);
        env.call_static_method(
            PLATFORM_CLASS,
            "startSync",
            "(Landroid/content/Context;Ljava/lang/String;)V",
            &[JValue::Object(context), JValue::Object(&java_text_obj)],
        )
        .map_err(|err| jni_err("Arka plan servisi başlatılamadı", err))?;
        Ok(())
    })
}

pub fn update_sync_notification(title: &str, text: &str) {
    let result = with_context(|env, context| {
        let java_title = env
            .new_string(title)
            .map_err(|err| jni_err("Bildirim başlığı kodlanamadı", err))?;
        let java_text = env
            .new_string(text)
            .map_err(|err| jni_err("Bildirim metni kodlanamadı", err))?;
        let title_obj = JObject::from(java_title);
        let text_obj = JObject::from(java_text);
        env.call_static_method(
            PLATFORM_CLASS,
            "updateSyncProgress",
            "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;)V",
            &[
                JValue::Object(context),
                JValue::Object(&title_obj),
                JValue::Object(&text_obj),
            ],
        )
        .map_err(|err| jni_err("Bildirim güncellenemedi", err))?;
        Ok(())
    });
    if let Err(err) = result {
        log::warn!("update_sync_notification failed: {err}");
    }
}

/// Posts the final success/failure notification and stops the foreground service.
pub fn finish_sync_notification(ok: bool, title: &str, text: &str) {
    let result = with_context(|env, context| {
        let java_title = env
            .new_string(title)
            .map_err(|err| jni_err("Bildirim başlığı kodlanamadı", err))?;
        let java_text = env
            .new_string(text)
            .map_err(|err| jni_err("Bildirim metni kodlanamadı", err))?;
        let title_obj = JObject::from(java_title);
        let text_obj = JObject::from(java_text);
        env.call_static_method(
            PLATFORM_CLASS,
            "finishSync",
            "(Landroid/content/Context;ZLjava/lang/String;Ljava/lang/String;)V",
            &[
                JValue::Object(context),
                JValue::Bool(ok as u8),
                JValue::Object(&title_obj),
                JValue::Object(&text_obj),
            ],
        )
        .map_err(|err| jni_err("Bildirim tamamlanamadı", err))?;
        Ok(())
    });
    if let Err(err) = result {
        log::warn!("finish_sync_notification failed: {err}");
    }
}

pub fn open_url(url: &str) -> Result<(), String> {
    with_context(|env, context| {
        let action = env
            .new_string("android.intent.action.VIEW")
            .map_err(|err| jni_err("Intent eylemi oluşturulamadı", err))?;
        let action_obj = JObject::from(action);
        let intent = env
            .new_object(
                "android/content/Intent",
                "(Ljava/lang/String;)V",
                &[JValue::Object(&action_obj)],
            )
            .map_err(|err| jni_err("Tarayıcı açma isteği oluşturulamadı", err))?;

        let url_string = env
            .new_string(url)
            .map_err(|err| jni_err("Adres kodlanamadı", err))?;
        let url_obj = JObject::from(url_string);
        let uri = env
            .call_static_method(
                "android/net/Uri",
                "parse",
                "(Ljava/lang/String;)Landroid/net/Uri;",
                &[JValue::Object(&url_obj)],
            )
            .and_then(|value| value.l())
            .map_err(|err| jni_err("Adres çözümlenemedi", err))?;

        env.call_method(
            &intent,
            "setData",
            "(Landroid/net/Uri;)Landroid/content/Intent;",
            &[JValue::Object(&uri)],
        )
        .map_err(|err| jni_err("Adres tarayıcı isteğine eklenemedi", err))?;
        env.call_method(
            &intent,
            "addFlags",
            "(I)Landroid/content/Intent;",
            &[JValue::Int(FLAG_ACTIVITY_NEW_TASK)],
        )
        .map_err(|err| jni_err("Intent bayrağı eklenemedi", err))?;

        env.call_method(
            context,
            "startActivity",
            "(Landroid/content/Intent;)V",
            &[JValue::Object(&intent)],
        )
        .map_err(|err| jni_err("Tarayıcı açılamadı", err))?;
        Ok(())
    })
}
