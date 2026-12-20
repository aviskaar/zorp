use serde_json::json;
use std::fs;
use std::path::Path;
use tempfile::tempdir;
use zorp_train::specialize::*;

fn session() -> Session {
    Session {
        id: "s1".into(),
        goal: "spot scam texts".into(),
        data_path: "/data/rows.csv".into(),
        created_at_unix: 1_798_000_000,
        approvals: vec![],
        running: None,
        error: None,
        run_id: None,
        agent_note: None,
    }
}

fn eda() -> serde_json::Value {
    json!({"rows": 120, "columns": {
        "sender": {"distinct": 60},
        "text": {"distinct": 120},
        "label": {"distinct": 2, "label_counts": {"ok": 60, "scam": 60}}
    }})
}

fn plan() -> Plan {
    Plan {
        task: "classify".into(),
        text_column: "text".into(),
        target_column: "label".into(),
        group_column: Some("sender".into()),
        labels: vec!["ok".into(), "scam".into()],
        metric: "macro_f1".into(),
        base_model: "mlx-community/Qwen3-0.6B-4bit".into(),
        instruction: "Is this a scam? Answer scam or ok.".into(),
    }
}

fn write(dir: &Path, name: &str, v: serde_json::Value) {
    let p = dir.join(name);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, v.to_string()).unwrap();
}

#[test]
fn each_step_waits_for_the_files_and_approvals_before_it() {
    let tmp = tempdir().unwrap();
    let (dir, models) = (tmp.path(), tmp.path().join("models"));
    let mut s = session();
    assert_eq!(stage(dir, &s, &models), Stage::Created);
    assert_eq!(
        missing_for(dir, &s, &models, Stage::Planned),
        vec!["eda.json"]
    );

    write(dir, "eda.json", eda());
    write(dir, "plan.json", serde_json::to_value(plan()).unwrap());
    assert_eq!(stage(dir, &s, &models), Stage::Planned);
    // A plan nobody approved does not split the data.
    assert_eq!(missing_for(dir, &s, &models, Stage::Split).len(), 2);
    s.approvals = vec!["data".into(), "plan".into()];
    assert!(missing_for(dir, &s, &models, Stage::Split).is_empty());

    // No baseline before a clean split exists.
    assert!(!missing_for(dir, &s, &models, Stage::Baselined).is_empty());
    for f in ["split/train.jsonl", "split/val.jsonl", "split/test.jsonl"] {
        write(dir, f, json!({}));
    }
    write(
        dir,
        "split/overlap.json",
        json!({"overlap": {"train_test": 0, "train_val": 0, "val_test": 0}, "test_sha256": "abc"}),
    );
    assert!(missing_for(dir, &s, &models, Stage::Baselined).is_empty());

    // Training waits for a baseline on this test file and for a yes.
    assert!(missing_for(dir, &s, &models, Stage::Trained).contains(&"baseline.json".to_string()));
    write(
        dir,
        "baseline.json",
        json!({"value": 0.33, "test_sha256": "other"}),
    );
    s.approvals.push("train".into());
    assert_eq!(
        missing_for(dir, &s, &models, Stage::Trained),
        vec!["a baseline scored on this test split"]
    );
    write(
        dir,
        "baseline.json",
        json!({"value": 0.33, "test_sha256": "abc"}),
    );
    assert!(missing_for(dir, &s, &models, Stage::Trained).is_empty());
    assert_eq!(stage(dir, &s, &models), Stage::Baselined);

    // Scoring the tuned model waits for the fine-tune to finish.
    s.run_id = Some("spec-s1".into());
    assert_eq!(
        missing_for(dir, &s, &models, Stage::Evaluated),
        vec!["a finished fine-tune"]
    );
    write(&models, "spec-s1/adapters/checkpoint.json", json!({}));
    assert_eq!(stage(dir, &s, &models), Stage::Trained);
    write(dir, "final.json", json!({}));
    assert_eq!(stage(dir, &s, &models), Stage::Evaluated);
}

#[test]
fn a_split_with_a_shared_group_is_refused() {
    let tmp = tempdir().unwrap();
    let s = session();
    for f in ["split/train.jsonl", "split/val.jsonl", "split/test.jsonl"] {
        write(tmp.path(), f, json!({}));
    }
    write(
        tmp.path(),
        "split/overlap.json",
        json!({"overlap": {"train_test": 1, "train_val": 0, "val_test": 0}}),
    );
    let missing = missing_for(tmp.path(), &s, &tmp.path().join("m"), Stage::Baselined);
    assert_eq!(missing.len(), 1);
    assert!(missing[0].contains("no group in two splits"));
}

#[test]
fn a_plan_is_checked_against_the_data() {
    let models = vec!["mlx-community/Qwen3-0.6B-4bit".to_string()];
    assert!(check_plan(&plan(), &eda(), &models).is_empty());

    let mut p = plan();
    p.instruction = "Rate this message from 1 to 5.".into();
    let problems = check_plan(&p, &eda(), &models);
    assert!(
        problems
            .iter()
            .any(|m| m.contains("never names the label \"scam\"")),
        "{problems:?}"
    );

    let mut p = plan();
    p.labels = vec!["ok".into(), "spam".into()];
    p.metric = "accuracy".into();
    p.group_column = Some("label".into());
    p.base_model = "some/other-model".into();
    let problems = check_plan(&p, &eda(), &models);
    assert!(problems.iter().any(|m| m.contains("exactly the values")));
    assert!(problems.iter().any(|m| m.contains("macro_f1")));
    assert!(problems.iter().any(|m| m.contains("cannot be the target")));
    assert!(problems.iter().any(|m| m.contains("not a base model")));

    let mut p = plan();
    p.target_column = "text".into();
    assert!(check_plan(&p, &eda(), &models)
        .iter()
        .any(|m| m.contains("same column")));
}

#[test]
fn the_base_model_is_kept_when_tuning_does_worse() {
    assert_eq!(verdict(0.5, 0.4), ("base", 0.0));
    let (kept, gain) = verdict(0.33, 0.9);
    assert_eq!(kept, "tuned");
    assert!((gain - 0.57).abs() < 1e-9);
}

#[test]
fn the_audit_catches_a_number_no_step_wrote() {
    let tmp = tempdir().unwrap();
    write(tmp.path(), "eda.json", eda());
    write(
        tmp.path(),
        "baseline.json",
        json!({"value": 0.3333333, "accuracy": 0.5}),
    );
    let honest = "120 rows, 60 of them scam; the base model scores 0.33 macro-F1 and 50% accuracy, using 2 labels.";
    assert!(
        audit(honest, tmp.path()).is_empty(),
        "{:?}",
        audit(honest, tmp.path())
    );
    let made_up = "Fine-tuning should reach 0.92 macro-F1, about 87% accuracy, on 1,500 rows.";
    assert_eq!(audit(made_up, tmp.path()), vec!["0.92", "87%", "1500"]);
}

#[test]
fn training_settings_follow_the_split_size() {
    let (batch, iters, lr, every) = training_settings(96);
    assert_eq!((batch, iters), (4, 72));
    assert!(lr >= 1e-5);
    assert_eq!(every, 12);
    assert_eq!(training_settings(1).0, 1);
    assert_eq!(training_settings(100_000).1, 2000);
}
