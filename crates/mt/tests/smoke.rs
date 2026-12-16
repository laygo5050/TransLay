//! 有 DLL 和英中模型时才真正翻译；缺文件就跳过。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use mt::{Library, Translator};

static LOCK: Mutex<()> = Mutex::new(());

fn prepare() -> Option<(Arc<Library>, PathBuf)> {
    let config = PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../models/bergamot/enzh/config.yml"
    ));
    let dev_dll = PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../deps/bin/translay_bergamot.dll"
    ));
    let exe_dll = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("translay_bergamot.dll")));
    let dll_ok = dev_dll.is_file() || exe_dll.as_ref().is_some_and(|p| p.is_file());
    if !dll_ok || !config.is_file() {
        eprintln!("跳过：translay_bergamot.dll 或 models/bergamot/enzh/config.yml 不存在");
        return None;
    }
    let lib = Library::load(None).expect("DLL 在，但加载失败");
    Some((lib, config))
}

fn with_translator(f: impl FnOnce(&Translator)) {
    let Some((lib, config)) = prepare() else {
        return;
    };
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let translator = Translator::new(&lib, &config, None, 2).expect("创建引擎");
    f(&translator);
}

fn has_han(s: &str) -> bool {
    s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

#[test]
fn fix_zh_punct_is_exported() {
    assert_eq!(mt::fix_zh_punct("问题? 发送邮件"), "问题？发送邮件");
}

#[test]
fn hello_has_han() {
    with_translator(|tr| {
        let got = tr.translate(&["Hello world"], false).unwrap();
        assert_eq!(got.len(), 1);
        assert!(!got[0].is_empty(), "{got:?}");
        assert!(has_han(&got[0]), "{got:?}");
    });
}

#[test]
fn empty_inputs() {
    with_translator(|tr| {
        assert_eq!(tr.translate(&[""], false).unwrap(), vec![String::new()]);
        assert_eq!(tr.translate(&[], false).unwrap(), Vec::<String>::new());
    });
}

#[test]
fn batch_matches_single_and_keeps_order() {
    const TEXTS: [&str; 3] = [
        "Please open the settings window.",
        "The battery is fully charged.",
        "Cats usually sleep during the day.",
    ];
    with_translator(|tr| {
        let batch = tr.translate(&TEXTS, false).unwrap();
        assert_eq!(batch.len(), 3);
        for (i, text) in TEXTS.iter().enumerate() {
            let one = tr.translate(&[*text], false).unwrap();
            assert_eq!(one, vec![batch[i].clone()], "第 {i} 段");
        }
        assert_ne!(batch[0], batch[1]);
        assert_ne!(batch[1], batch[2]);
    });
}

#[test]
fn html_keeps_tags() {
    with_translator(|tr| {
        let got = tr
            .translate(&["Click <b>Save</b> to keep your changes."], true)
            .unwrap();
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].matches("<b>").count(), 1, "{got:?}");
        assert_eq!(got[0].matches("</b>").count(), 1, "{got:?}");
    });
}

#[test]
fn missing_config_is_an_error() {
    let Some((lib, _)) = prepare() else {
        return;
    };
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let missing = Path::new("models/bergamot/enzh/no-such-config.yml");
    match Translator::new(&lib, missing, None, 2) {
        Ok(_) => panic!("不存在的配置应该返回错误"),
        Err(err) => assert!(!err.to_string().is_empty(), "{err}"),
    }
}

#[test]
fn concurrent_matches_serial() {
    const TEXTS: [&str; 3] = [
        "Save the current document before closing.",
        "Your session has expired.",
        "Check for updates and restart.",
    ];
    with_translator(|tr| {
        let expected = tr.translate(&TEXTS, false).unwrap();
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for _ in 0..4 {
                handles.push(scope.spawn(|| {
                    let mut out = Vec::new();
                    for _ in 0..5 {
                        out.push(tr.translate(&TEXTS, false).unwrap());
                    }
                    out
                }));
            }
            for handle in handles {
                let batches = handle.join().expect("线程中途退出");
                assert_eq!(batches.len(), 5);
                for batch in batches {
                    assert_eq!(batch, expected);
                }
            }
        });
    });
}

#[test]
fn two_translators_then_a_third() {
    let Some((lib, config)) = prepare() else {
        return;
    };
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    {
        let first = Translator::new(&lib, &config, None, 2).unwrap();
        let got = first.translate(&["Hello"], false).unwrap();
        assert!(has_han(&got[0]), "{got:?}");
    }
    {
        let second = Translator::new(&lib, &config, None, 2).unwrap();
        let got = second.translate(&["Thanks"], false).unwrap();
        assert!(!got[0].is_empty(), "{got:?}");
    }
    let third = Translator::new(&lib, &config, None, 2).unwrap();
    let got = third.translate(&["Hello"], false).unwrap();
    assert!(has_han(&got[0]), "{got:?}");
}

#[test]
fn cold_start_many_workers_many_texts() {
    // 以前 worker 第一次翻译时才建计算图，几个同时建会访问违例。现在建引擎时按顺序建好。
    let Some((lib, config)) = prepare() else {
        return;
    };
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let texts = [
        "Save the current document before closing.",
        "Your session has expired.",
        "Check for updates and restart.",
        "The file could not be found.",
        "Please choose a language.",
        "Show hidden files and folders.",
    ];
    for _ in 0..3 {
        let tr = Translator::new(&lib, &config, None, 4).unwrap();
        let got = tr.translate(&texts, false).unwrap();
        assert_eq!(got.len(), texts.len());
        assert!(got.iter().all(|s| has_han(s)), "{got:?}");
    }
}

/// 模型目录的路径里有中文和空格（用户名是中文时 %LOCALAPPDATA% 就是这样）。
#[test]
fn non_ascii_model_dir() {
    let Some((lib, config)) = prepare() else {
        return;
    };
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let src = config.parent().expect("模型目录");
    let dir = std::env::temp_dir().join(format!("translay 模型测试 {}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    for entry in std::fs::read_dir(src).expect("读模型目录") {
        let path = entry.expect("目录项").path();
        if path.is_file() {
            std::fs::copy(&path, dir.join(path.file_name().expect("文件名"))).expect("复制模型");
        }
    }
    let result = (|| {
        let translator = Translator::new(&lib, &dir.join("config.yml"), None, 1)?;
        translator.translate(&["Hello."], false)
    })();
    let missing = Translator::new(&lib, &dir.join("no-such-config.yml"), None, 1);
    let _ = std::fs::remove_dir_all(&dir);
    let out = result.expect("中文路径下创建引擎并翻译");
    assert!(has_han(&out[0]), "{out:?}");
    let err = missing.err().expect("不存在的配置应该返回错误").to_string();
    assert!(
        err.contains("模型测试"),
        "错误信息里的路径应该是原样的 UTF-8：{err}"
    );
}

#[test]
fn only_one_engine_at_a_time() {
    with_translator(|first| {
        let Some((lib, config)) = prepare() else {
            return;
        };
        let err = Translator::new(&lib, &config, None, 1)
            .err()
            .expect("已有引擎时再创建应该返回错误")
            .to_string();
        assert!(err.contains("one engine"), "{err}");
        // 第一个引擎不受影响
        let got = first.translate(&["Hello"], false).unwrap();
        assert!(has_han(&got[0]), "{got:?}");
    });
}
