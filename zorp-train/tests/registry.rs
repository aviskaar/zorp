use std::fs;
use tempfile::tempdir;
use zorp_train::environment::TrainingEnvironment;
use zorp_train::manifest::CheckpointMetadata;
use zorp_train::registry::ModelRegistry;

#[test]
fn test_registry_empty_dir() {
    let tmp = tempdir().unwrap();
    let reg = ModelRegistry::new(tmp.path().to_path_buf());
    let list = reg.list_checkpoints();
    assert_eq!(list.len(), 0);
}

#[test]
fn test_registry_nonexistent_dir() {
    let tmp = tempdir().unwrap();
    let reg = ModelRegistry::new(tmp.path().join("does_not_exist"));
    let list = reg.list_checkpoints();
    assert_eq!(list.len(), 0);
}

#[test]
fn test_registry_list_checkpoints_direct_and_nested() {
    let tmp = tempdir().unwrap();
    let models_dir = tmp.path().to_path_buf();

    // 1. Direct checkpoint: models_dir/model_alpha/model.safetensors
    let dir_alpha = models_dir.join("model_alpha");
    fs::create_dir_all(&dir_alpha).unwrap();
    fs::write(dir_alpha.join("model.safetensors"), b"alpha_weights").unwrap();

    // 2. Nested checkpoint in runs/*/checkpoints/*: models_dir/runs/run_beta/checkpoints/step_100/model.safetensors
    let dir_beta = models_dir
        .join("runs")
        .join("run_beta")
        .join("checkpoints")
        .join("step_100");
    fs::create_dir_all(&dir_beta).unwrap();
    fs::write(dir_beta.join("model.safetensors"), b"beta_weights").unwrap();

    // 3. Nested checkpoint with custom checkpoint.json: models_dir/runs/run_gamma/step_250/model.safetensors
    let dir_gamma = models_dir.join("runs").join("run_gamma").join("step_250");
    fs::create_dir_all(&dir_gamma).unwrap();
    fs::write(dir_gamma.join("model.safetensors"), b"gamma_weights").unwrap();
    let gamma_meta = CheckpointMetadata {
        run_id: "custom_gamma".to_string(),
        step: 250,
        loss: 1.45,
        checkpoint_dir: dir_gamma.to_string_lossy().to_string(),
        created_at_iso: "2026-09-14T10:00:00Z".to_string(),
        kind: "pretrain".to_string(),
        base_model: None,
        can_chat: false,
    };
    fs::write(
        dir_gamma.join("checkpoint.json"),
        serde_json::to_string(&gamma_meta).unwrap(),
    )
    .unwrap();

    // 4. Ignored directory without model.safetensors
    let dir_ignored = models_dir.join("ignored_dir");
    fs::create_dir_all(&dir_ignored).unwrap();
    fs::write(dir_ignored.join("notes.txt"), b"not a model").unwrap();

    let reg = ModelRegistry::new(models_dir);
    let mut list = reg.list_checkpoints();
    assert_eq!(list.len(), 3, "expected 3 checkpoints, got {:?}", list);

    // Sort by run_id for deterministic assertion
    list.sort_by(|a, b| a.run_id.cmp(&b.run_id));

    // Assert custom_gamma metadata
    let gamma = list
        .iter()
        .find(|c| c.run_id == "custom_gamma")
        .expect("custom_gamma found");
    assert_eq!(gamma.step, 250);
    assert_eq!(gamma.loss, 1.45);
    assert_eq!(gamma.created_at_iso, "2026-09-14T10:00:00Z");

    // Assert model_alpha metadata
    let alpha = list
        .iter()
        .find(|c| c.run_id == "model_alpha")
        .expect("model_alpha found");
    assert_eq!(alpha.step, 0);

    // Assert run_beta metadata
    let beta = list
        .iter()
        .find(|c| c.run_id == "run_beta")
        .expect("run_beta found");
    assert_eq!(beta.step, 100);
}

#[cfg(unix)]
#[tokio::test]
async fn test_registry_serve_and_stop_lifecycle() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempdir().unwrap();
    let env_dir = tmp.path().join("mock-env");
    let bin_dir = env_dir.join("bin");
    fs::create_dir_all(&bin_dir).unwrap();

    // Python wrapper script pointing to system python3
    let py_path = bin_dir.join("python3");
    let wrapper = "#!/bin/sh\nexec python3 \"$@\"\n";
    fs::write(&py_path, wrapper).unwrap();
    let mut perms = fs::metadata(&py_path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&py_path, perms).unwrap();

    let env = TrainingEnvironment::new(env_dir);

    let models_dir = tmp.path().join("models");
    let ckpt_dir = models_dir.join("test_model");
    fs::create_dir_all(&ckpt_dir).unwrap();
    fs::write(ckpt_dir.join("model.safetensors"), b"weights").unwrap();
    fs::write(ckpt_dir.join("tokenizer.json"), b"{}").unwrap();
    fs::write(ckpt_dir.join("config.json"), br#"{"vocab_size": 32}"#).unwrap();

    let reg = ModelRegistry::new(models_dir);
    assert!(!reg.is_serving());
    assert_eq!(reg.active_port(), None);

    // Launch server on ephemeral port. It binds before loading the model.
    let port = reg
        .serve_checkpoint(&env, &ckpt_dir)
        .await
        .expect("server starts");
    assert!(port > 0, "bound port must be > 0");
    assert!(reg.is_serving());
    assert_eq!(reg.active_port(), Some(port));

    // The scripts live in their own folder; the checkpoint is left as it was.
    let mut ckpt_entries: Vec<_> = fs::read_dir(&ckpt_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    ckpt_entries.sort();
    assert_eq!(
        ckpt_entries,
        vec!["config.json", "model.safetensors", "tokenizer.json"],
        "checkpoint dir must remain clean without temporary script files"
    );

    // These weights are not a model. The answer says the model could not
    // load; it is never text the model did not write.
    let chat_url = format!("http://127.0.0.1:{port}/v1/chat/completions");
    let chat_req = serde_json::json!({
        "model": "test-model",
        "messages": [{"role": "user", "content": "What is reinforcement learning?"}]
    });
    match ureq::post(&chat_url).send_json(chat_req) {
        Err(ureq::Error::Status(500, resp)) => {
            let body: serde_json::Value = resp.into_json().expect("valid JSON error");
            assert!(
                body["error"]["message"]
                    .as_str()
                    .is_some_and(|m| !m.is_empty()),
                "the error says why: {body}"
            );
        }
        other => panic!("a checkpoint that cannot load must answer 500, got {other:?}"),
    }

    // Stop server
    reg.stop_server().expect("stop_server succeeds");
    assert!(!reg.is_serving());
    assert_eq!(reg.active_port(), None);

    // Repeated stop should be safe
    reg.stop_server().expect("repeated stop_server succeeds");
}

/// The record mlx_train.py writes beside each checkpoint, exactly as it
/// writes it: Models shows its loss and time, not 0.0 and a placeholder.
#[test]
fn a_pretrain_checkpoint_record_from_the_trainer_is_read() {
    let tmp = tempdir().unwrap();
    let models_dir = tmp.path().join("models");
    let dir = models_dir.join("run-7").join("step_40");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("model.safetensors"), b"w").unwrap();
    fs::write(dir.join("tokenizer.json"), b"{}").unwrap();
    fs::write(
        dir.join("checkpoint.json"),
        br#"{"kind": "pretrain", "run_id": "run-7", "step": 40, "loss": 3.25, "created_at_iso": "2026-12-19T21:40:00Z"}"#,
    )
    .unwrap();
    let listed = ModelRegistry::new(models_dir).list_checkpoints();
    let c = listed.iter().find(|c| c.run_id == "run-7").expect("listed");
    assert_eq!((c.step, c.loss), (40, 3.25));
    assert_eq!(c.created_at_iso, "2026-12-19T21:40:00Z");
    assert_eq!(c.kind, "pretrain");
    assert!(c.can_chat);
}

/// A checkpoint trained on synthetic tokens has no tokenizer, so it cannot
/// write text. Serving it is refused before any process starts, and the
/// listing says it cannot chat.
#[tokio::test]
async fn a_checkpoint_without_a_tokenizer_is_not_served_and_says_so() {
    let tmp = tempdir().unwrap();
    let models_dir = tmp.path().join("models");
    let ckpt_dir = models_dir.join("synthetic").join("step_10");
    fs::create_dir_all(&ckpt_dir).unwrap();
    fs::write(ckpt_dir.join("model.safetensors"), b"weights").unwrap();
    let with_tok = models_dir.join("corpus").join("step_10");
    fs::create_dir_all(&with_tok).unwrap();
    fs::write(with_tok.join("model.safetensors"), b"weights").unwrap();
    fs::write(with_tok.join("tokenizer.json"), b"{}").unwrap();

    let reg = ModelRegistry::new(models_dir);
    let listed = reg.list_checkpoints();
    let can = |run: &str| listed.iter().find(|c| c.run_id == run).unwrap().can_chat;
    assert!(!can("synthetic"));
    assert!(can("corpus"));

    let env = TrainingEnvironment::new(tmp.path().join("no-env"));
    let err = reg.serve_checkpoint(&env, &ckpt_dir).await.unwrap_err();
    assert!(err.contains("no tokenizer"), "{err}");
    assert!(!reg.is_serving());
}

/// A checkpoint id from a request is looked up, never joined onto a path.
///
/// `serve_checkpoint` starts a Python process pointed at the directory it
/// is handed. When the id was joined onto the models directory, `../`
/// segments walked out of it, and an id that was already absolute skipped
/// it entirely, so a request could name any directory on the machine.
/// Resolution answers only with a directory `list_checkpoints` found.
#[test]
fn resolve_checkpoint_refuses_a_path_the_listing_never_offered() {
    let tmp = tempdir().unwrap();
    let models_dir = tmp.path().join("models");

    let listed = models_dir.join("run_alpha");
    fs::create_dir_all(&listed).unwrap();
    fs::write(listed.join("model.safetensors"), b"alpha").unwrap();

    // A checkpoint shaped directory that sits outside the models directory.
    let outside = tmp.path().join("elsewhere").join("not_ours");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("model.safetensors"), b"someone else's").unwrap();

    let reg = ModelRegistry::new(models_dir.clone());

    // The listing's own path, and the path under the models directory, are
    // the two things a browser sends back.
    assert_eq!(
        reg.resolve_checkpoint(&listed.to_string_lossy()),
        Some(listed.clone())
    );
    assert_eq!(reg.resolve_checkpoint("run_alpha"), Some(listed));

    // An absolute path outside the models directory.
    assert_eq!(reg.resolve_checkpoint(&outside.to_string_lossy()), None);

    // The same one reached by walking out of the models directory.
    let traversal = format!(
        "../{}/{}",
        tmp.path()
            .join("elsewhere")
            .file_name()
            .unwrap()
            .to_string_lossy(),
        "not_ours"
    );
    assert_eq!(reg.resolve_checkpoint(&traversal), None);

    // And a directory that exists but holds no weights, so the listing
    // never named it.
    fs::create_dir_all(models_dir.join("empty_dir")).unwrap();
    assert_eq!(reg.resolve_checkpoint("empty_dir"), None);
    assert_eq!(reg.resolve_checkpoint(""), None);
}

/// A start that fails says why. The reason lives on the Python process's
/// stderr and nowhere else, so an error that drops it leaves a caller with
/// "it timed out" and nothing to act on.
#[cfg(unix)]
#[tokio::test]
async fn a_server_that_will_not_start_reports_what_it_printed() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempdir().unwrap();
    let bin_dir = tmp.path().join("mock-env").join("bin");
    fs::create_dir_all(&bin_dir).unwrap();

    let py_path = bin_dir.join("python3");
    fs::write(
        &py_path,
        "#!/bin/sh\necho 'ModuleNotFoundError: No module named mlx' >&2\nexit 1\n",
    )
    .unwrap();
    let mut perms = fs::metadata(&py_path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&py_path, perms).unwrap();

    let ckpt_dir = tmp.path().join("models").join("test_model");
    fs::create_dir_all(&ckpt_dir).unwrap();
    fs::write(ckpt_dir.join("tokenizer.json"), b"{}").unwrap();

    let env = TrainingEnvironment::new(tmp.path().join("mock-env"));
    let reg = ModelRegistry::new(tmp.path().join("models"));

    let err = reg
        .serve_checkpoint(&env, &ckpt_dir)
        .await
        .expect_err("a server that exits cannot be serving");
    assert!(
        err.contains("No module named mlx"),
        "the error must carry what the process printed, got: {err}"
    );
    assert!(!reg.is_serving());
}

/// A fine-tune's adapter dir is listed once the run wrote checkpoint.json,
/// with the base model it needs to be served. One still running is not.
#[test]
fn a_finished_finetune_is_listed_with_its_base_model() {
    let tmp = tempdir().unwrap();
    let done = tmp.path().join("ft-1").join("adapters");
    fs::create_dir_all(&done).unwrap();
    fs::write(done.join("adapters.safetensors"), b"w").unwrap();
    fs::write(
        done.join("checkpoint.json"),
        r#"{"kind":"finetune","run_id":"ft-1","step":20,"loss":0.7,"base_model":"org/base","created_at_iso":"t"}"#,
    )
    .unwrap();
    let running = tmp.path().join("ft-2").join("adapters");
    fs::create_dir_all(&running).unwrap();
    fs::write(running.join("adapters.safetensors"), b"w").unwrap();

    let list = ModelRegistry::new(tmp.path().to_path_buf()).list_checkpoints();
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(list[0].run_id, "ft-1");
    assert_eq!(list[0].kind, "finetune");
    assert_eq!(list[0].base_model.as_deref(), Some("org/base"));
    assert_eq!(list[0].step, 20);
}

#[tokio::test]
async fn a_finetune_without_a_base_model_is_refused_before_starting_anything() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path().join("ft").join("adapters");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("adapters.safetensors"), b"w").unwrap();
    fs::write(
        dir.join("checkpoint.json"),
        r#"{"kind":"finetune","run_id":"ft"}"#,
    )
    .unwrap();
    let reg = ModelRegistry::new(tmp.path().to_path_buf());
    let env = TrainingEnvironment::new(tmp.path().join("no-env"));
    let err = reg.serve_checkpoint(&env, &dir).await.unwrap_err();
    assert!(err.contains("base model"), "{err}");
    assert!(!reg.is_serving());
}
