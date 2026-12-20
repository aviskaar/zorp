use zorp_train::manifest::{
    ArchitectureRecipe, CheckpointMetadata, DatasetManifest, FineTuneJobConfig, TokenizerConfig,
    TrainEvent, TrainingJobConfig,
};

#[test]
fn fine_tune_config_round_trips_and_requires_a_dataset() {
    let config = FineTuneJobConfig {
        run_id: "ft-1".into(),
        method: "lora".into(),
        base_model: "my-checkpoint".into(),
        dataset_path: "/tmp/ds.jsonl".into(),
        learning_rate: 1e-5,
        batch_size: 2,
        iters: 200,
        lora_layers: 8,
        checkpoint_every_steps: 50,
        val_dataset_path: String::new(),
        max_seq_length: 8192,
        grad_checkpoint: true,
    };
    let json = serde_json::to_string(&config).unwrap();
    let back: FineTuneJobConfig = serde_json::from_str(&json).unwrap();
    assert_eq!(config, back);
    // dataset_path is not optional: the type has no way to express a
    // fine-tune with no data, which is the point.
    assert!(serde_json::from_str::<FineTuneJobConfig>(
        r#"{"run_id":"x","method":"lora","base_model":"m","learning_rate":1e-5,"batch_size":1,"iters":1,"lora_layers":1,"checkpoint_every_steps":1}"#
    )
    .is_err());
}

/// A job written before these three keys existed still loads.
#[test]
fn fine_tune_config_without_the_new_keys_gets_defaults() {
    let config: FineTuneJobConfig = serde_json::from_str(
        r#"{"run_id":"x","method":"lora","base_model":"m","dataset_path":"/d","learning_rate":1e-5,"batch_size":1,"iters":1,"lora_layers":1,"checkpoint_every_steps":1}"#,
    )
    .expect("deserialize");
    assert_eq!(
        (
            config.val_dataset_path.as_str(),
            config.max_seq_length,
            config.grad_checkpoint
        ),
        ("", 8192, true)
    );
}

#[test]
fn test_architecture_recipe_serde() {
    let yaml = r#"
name: zorp-dense-250m
family: qwen-inspired
vocab_size: 32768
max_position_embeddings: 2048
hidden_size: 896
intermediate_size: 2432
num_hidden_layers: 24
num_attention_heads: 14
num_key_value_heads: 2
rms_norm_eps: 0.000001
rope_theta: 1000000.0
qk_norm: true
tie_word_embeddings: true
"#;
    let recipe: ArchitectureRecipe = serde_yaml::from_str(yaml).expect("parse recipe");
    assert_eq!(recipe.name, "zorp-dense-250m");
    assert_eq!(recipe.hidden_size, 896);
    assert_eq!(recipe.num_attention_heads, 14);
    assert_eq!(recipe.num_key_value_heads, 2);
    assert!(recipe.qk_norm);
    assert!(recipe.tie_word_embeddings);
}

#[test]
fn test_dataset_manifest_serde() {
    let json = r#"{
        "id": "fineweb-edu-sub",
        "name": "FineWeb-Edu Subset",
        "source_path": "/tmp/data.jsonl",
        "total_documents": 1000,
        "approx_tokens": 1500000,
        "sample_documents": ["First document text", "Second document text"]
    }"#;
    let manifest: DatasetManifest = serde_json::from_str(json).expect("parse dataset manifest");
    assert_eq!(manifest.id, "fineweb-edu-sub");
    assert_eq!(manifest.total_documents, 1000);
    assert_eq!(manifest.sample_documents.len(), 2);
}

#[test]
fn test_tokenizer_config_default_special_tokens() {
    let json = r#"{
        "name": "zorp-tok-32k",
        "vocab_size": 32768
    }"#;
    let config: TokenizerConfig = serde_json::from_str(json).expect("parse tokenizer config");
    assert_eq!(config.name, "zorp-tok-32k");
    assert_eq!(config.vocab_size, 32768);
    assert_eq!(config.special_tokens.len(), 4);
    assert_eq!(config.special_tokens[0], "<|endoftext|>");
}

#[test]
fn test_training_job_config_serde() {
    let config = TrainingJobConfig {
        run_id: "run-001".to_string(),
        dataset_id: "ds-001".to_string(),
        tokenizer_name: "tok-32k".to_string(),
        recipe_name: "dense-250m".to_string(),
        batch_size: 4,
        gradient_accumulation_steps: 8,
        learning_rate: 3e-4,
        warmup_steps: 100,
        max_tokens: 1_000_000,
        checkpoint_every_steps: 500,
        sample_every_steps: 100,
        tokenizer_dir: None,
        dataset_path: None,
        resume_from: None,
        token_cache: None,
        init_from: None,
        seq_len: None,
        grad_clip: None,
        seed: None,
        cache_limit_gb: None,
    };
    let serialized = serde_json::to_string(&config).expect("serialize config");
    let deserialized: TrainingJobConfig =
        serde_json::from_str(&serialized).expect("deserialize config");
    assert_eq!(config, deserialized);
}

#[test]
fn test_checkpoint_metadata_serde() {
    let meta = CheckpointMetadata {
        run_id: "run-001".to_string(),
        step: 500,
        loss: 2.45,
        checkpoint_dir: "/checkpoints/step-500".to_string(),
        created_at_iso: "2026-09-14T20:00:00Z".to_string(),
        kind: "pretrain".to_string(),
        base_model: None,
        can_chat: false,
    };
    let serialized = serde_json::to_string(&meta).expect("serialize metadata");
    let deserialized: CheckpointMetadata =
        serde_json::from_str(&serialized).expect("deserialize metadata");
    assert_eq!(meta, deserialized);
}

#[test]
fn test_train_event_serde() {
    let event = TrainEvent::Step {
        step: 42,
        loss: 1.85,
        lr: 0.0003,
        tokens: 100000,
        tok_per_sec: 1250.5,
        memory_gb: 14.2,
        eta_seconds: 3600,
        val_loss: None,
        peak_memory_gb: None,
        cache_memory_gb: None,
    };
    let serialized = serde_json::to_string(&event).expect("serialize event");
    assert!(serialized.contains("\"type\":\"step\""));
    let deserialized: TrainEvent = serde_json::from_str(&serialized).expect("deserialize event");
    assert_eq!(event, deserialized);
}

/// The Python side says whether it trained on a corpus or on synthetic
/// tokens. Serde drops unknown fields by default, so before these fields
/// existed on the enum that report parsed fine and was silently thrown
/// away, and the browser drew a loss curve with nothing saying what made
/// it. This is the test that fails if they go again.
#[test]
fn an_init_event_carries_what_the_run_trained_on() {
    let on_corpus: TrainEvent = serde_json::from_str(
        r#"{"type":"init","parameters":5476352,"device":"Apple Metal","memory_total_gb":0.02,
             "data":"corpus","corpus_tokens":818184,"dropped_tokens":109804,"mlx_lm_version":"0.32.3"}"#,
    )
    .expect("deserialize init");
    assert_eq!(
        on_corpus,
        TrainEvent::Init {
            parameters: 5_476_352,
            device: "Apple Metal".to_string(),
            memory_total_gb: 0.02,
            data: Some("corpus".to_string()),
            corpus_tokens: 818_184,
            dropped_tokens: 109_804,
            mlx_lm_version: Some("0.32.3".to_string()),
            val_tokens: 0,
            encode_seconds: None,
            token_cache_hit: None,
            resumed_from_step: None,
            resumed_from: None,
        }
    );

    let synthetic: TrainEvent = serde_json::from_str(
        r#"{"type":"init","parameters":1,"device":"Apple Metal","memory_total_gb":0.0,
             "data":"synthetic","corpus_tokens":0,"dropped_tokens":0}"#,
    )
    .expect("deserialize init");
    match synthetic {
        TrainEvent::Init { data, .. } => assert_eq!(data.as_deref(), Some("synthetic")),
        other => panic!("expected an init event, got {other:?}"),
    }

    // A run that said nothing keeps its init event and loses only the
    // claim. Dropping the whole event would take the parameter count and
    // the device off the page too.
    let silent: TrainEvent = serde_json::from_str(
        r#"{"type":"init","parameters":7,"device":"Apple Metal","memory_total_gb":1.0}"#,
    )
    .expect("deserialize init");
    match silent {
        TrainEvent::Init {
            data, parameters, ..
        } => {
            assert_eq!(data, None, "absent must not read as synthetic");
            assert_eq!(parameters, 7);
        }
        other => panic!("expected an init event, got {other:?}"),
    }
}

/// The fine-tune script reports validation loss as its own event. An event
/// the enum does not name is dropped by the supervisor without a word.
#[test]
fn a_validation_loss_event_is_kept() {
    let event: TrainEvent =
        serde_json::from_str(r#"{"type":"val","step":200,"loss":0.5}"#).expect("deserialize val");
    assert_eq!(
        event,
        TrainEvent::Val {
            step: 200,
            loss: 0.5
        }
    );
}
/// The validation loss rides on step events that evaluated it. Like the
/// corpus report above, a field the enum does not name is dropped in
/// silence by serde, so this pins it, and pins that a step that did not
/// evaluate reads as no validation loss rather than zero.
#[test]
fn a_step_event_carries_the_validation_loss_when_one_was_measured() {
    let measured: TrainEvent = serde_json::from_str(
        r#"{"type":"step","step":200,"loss":4.1,"lr":0.0003,"tokens":409600,"tok_per_sec":9000.0,
             "memory_gb":2.0,"eta_seconds":60,"val_loss":4.3}"#,
    )
    .expect("deserialize step");
    match measured {
        TrainEvent::Step { val_loss, .. } => assert_eq!(val_loss, Some(4.3)),
        other => panic!("expected a step event, got {other:?}"),
    }
    let unmeasured: TrainEvent = serde_json::from_str(
        r#"{"type":"step","step":10,"loss":9.0,"lr":0.0,"tokens":20480,"tok_per_sec":9000.0,
             "memory_gb":2.0,"eta_seconds":600}"#,
    )
    .expect("deserialize step");
    match unmeasured {
        TrainEvent::Step { val_loss, .. } => {
            assert_eq!(val_loss, None, "absent must not read as zero")
        }
        other => panic!("expected a step event, got {other:?}"),
    }
    let init: TrainEvent = serde_json::from_str(
        r#"{"type":"init","parameters":1,"device":"Apple Metal","memory_total_gb":1.0,
             "data":"corpus","corpus_tokens":990,"dropped_tokens":0,"val_tokens":10}"#,
    )
    .expect("deserialize init");
    match init {
        TrainEvent::Init { val_tokens, .. } => assert_eq!(val_tokens, 10),
        other => panic!("expected an init event, got {other:?}"),
    }
}

/// Peak and cached memory ride on step events. `memory_gb` alone reported
/// 0.28 GB for a run whose process held 11 GB, so a reader sizing a machine
/// from it would be off by forty times. Pins the fields and that absent is
/// not zero.
#[test]
fn a_step_event_carries_peak_and_cached_memory() {
    let step: TrainEvent = serde_json::from_str(
        r#"{"type":"step","step":10,"loss":9.0,"lr":0.0,"tokens":20480,"tok_per_sec":9000.0,
             "memory_gb":0.28,"eta_seconds":600,"peak_memory_gb":2.1,"cache_memory_gb":8.9}"#,
    )
    .expect("deserialize step");
    match step {
        TrainEvent::Step {
            peak_memory_gb,
            cache_memory_gb,
            ..
        } => {
            assert_eq!(peak_memory_gb, Some(2.1));
            assert_eq!(cache_memory_gb, Some(8.9));
        }
        other => panic!("expected a step event, got {other:?}"),
    }
    let old: TrainEvent = serde_json::from_str(
        r#"{"type":"step","step":10,"loss":9.0,"lr":0.0,"tokens":20480,"tok_per_sec":9000.0,
             "memory_gb":0.28,"eta_seconds":600}"#,
    )
    .expect("deserialize step");
    match old {
        TrainEvent::Step { peak_memory_gb, .. } => {
            assert_eq!(peak_memory_gb, None, "absent must not read as zero")
        }
        other => panic!("expected a step event, got {other:?}"),
    }
}

/// A job config saved before resume existed has neither field, and must
/// still parse as a fresh run rather than fail or invent a checkpoint.
#[test]
fn a_job_config_without_resume_fields_is_a_fresh_run() {
    let old: TrainingJobConfig = serde_json::from_str(
        r#"{"run_id":"r","dataset_id":"d","tokenizer_name":"t","recipe_name":"q",
             "batch_size":4,"gradient_accumulation_steps":1,"learning_rate":0.001,
             "warmup_steps":10,"max_tokens":100,"checkpoint_every_steps":10,
             "sample_every_steps":10}"#,
    )
    .expect("deserialize an old job config");
    assert_eq!(old.resume_from, None);
    assert_eq!(old.token_cache, None);
    let written = serde_json::to_string(&old).unwrap();
    assert!(
        !written.contains("resume_from") && !written.contains("token_cache"),
        "absent fields were written back: {written}"
    );
}

/// The init event of a resumed run says where it carried on from. Without
/// the fields on the enum serde would drop them in silence, and a resumed
/// run would read on the page as a fresh one starting at the resumed step.
#[test]
fn an_init_event_says_whether_the_run_was_resumed() {
    // The init line a real resumed run printed, trimmed of nothing.
    let resumed: TrainEvent = serde_json::from_str(
        r#"{"type":"init","parameters":42219520,"device":"Apple Metal","memory_total_gb":0.16,
             "data":"corpus","corpus_tokens":1004147221,"dropped_tokens":0,"val_tokens":5045965,
             "encode_seconds":3.1,"token_cache_hit":true,"resumed_from_step":2000,
             "resumed_from":"/runs/zorp-pt-40m/step_2000"}"#,
    )
    .expect("deserialize init");
    match resumed {
        TrainEvent::Init {
            resumed_from_step,
            resumed_from,
            token_cache_hit,
            encode_seconds,
            ..
        } => {
            assert_eq!(resumed_from_step, Some(2000));
            assert_eq!(resumed_from.as_deref(), Some("/runs/zorp-pt-40m/step_2000"));
            assert_eq!(token_cache_hit, Some(true));
            assert_eq!(encode_seconds, Some(3.1));
        }
        other => panic!("expected an init event, got {other:?}"),
    }

    let fresh: TrainEvent = serde_json::from_str(
        r#"{"type":"init","parameters":1,"device":"Apple Metal","memory_total_gb":0.0,
             "data":"corpus","corpus_tokens":10,"dropped_tokens":0}"#,
    )
    .expect("deserialize init");
    match fresh {
        TrainEvent::Init {
            resumed_from_step,
            token_cache_hit,
            ..
        } => {
            assert_eq!(
                resumed_from_step, None,
                "a fresh run must not read as resumed"
            );
            assert_eq!(token_cache_hit, None, "unreported must not read as a miss");
        }
        other => panic!("expected an init event, got {other:?}"),
    }
}

/// A listing saved before fine-tunes were listed has no `kind`, and is a
/// pretraining checkpoint rather than a parse error.
#[test]
fn checkpoint_metadata_without_kind_is_pretrain() {
    let meta: CheckpointMetadata = serde_json::from_str(
        r#"{"run_id":"r","step":1,"loss":1.0,"checkpoint_dir":"/c","created_at_iso":"t"}"#,
    )
    .unwrap();
    assert_eq!(meta.kind, "pretrain");
    assert_eq!(meta.base_model, None);
}

#[test]
fn a_done_event_is_kept() {
    let event: TrainEvent = serde_json::from_str(r#"{"type":"done"}"#).unwrap();
    assert_eq!(event, TrainEvent::Done);
    assert_eq!(serde_json::to_string(&event).unwrap(), r#"{"type":"done"}"#);
}
