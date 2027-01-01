use serde_json::json;
use std::{fs, path::Path};
use workflow_replay::java::select;

#[test]
fn a_job_gets_the_java_it_asks_for_or_fails() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("jdk");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("release"),
        "IMPLEMENTOR=\"x\"\nJAVA_VERSION=\"25.0.3\"\n",
    )
    .unwrap();
    let dir = dir.display().to_string();
    let jdks = [
        ("temurin-25".to_string(), dir.clone()),
        ("graalvm-25.3-25".to_string(), dir.clone()),
        ("temurin-21".to_string(), dir.clone()),
    ];
    let java = |version: &str| json!({"distribution": "temurin", "java-version": version});

    let script = select("actions/setup-java", &java("25"), &jdks).unwrap();
    assert!(script.contains(&format!("JAVA_HOME={dir}'")), "{script}");
    assert!(script.contains(&format!("{dir}/bin")) && !script.contains("GRAALVM_HOME"));
    assert!(!select("actions/setup-java", &java("25.0.3"), &jdks)
        .unwrap()
        .contains("exit 1"));

    let graal = json!({"version": "25.3", "java-version": "25", "distribution": "graalvm"});
    let script = select("graalvm/setup-graalvm", &graal, &jdks).unwrap();
    assert!(script.contains(&format!("GRAALVM_HOME={dir}'")), "{script}");

    // Another version, a folder with the wrong version, and another distribution.
    for (version, reason) in [
        ("25.0.4", "wanted 25.0.4, found 25.0.3"),
        ("21", "wanted 21, found 25.0.3"),
        ("17", "no --jdk temurin-17=DIR"),
    ] {
        let script = select("actions/setup-java", &java(version), &jdks).unwrap();
        assert!(
            script.contains(reason) && script.contains("exit 1"),
            "{script}"
        );
    }
    let other = json!({"distribution": "graalvm", "java-version": "25"});
    assert!(select("actions/setup-java", &other, &jdks)
        .unwrap()
        .contains("graalvm-25=DIR"));
    assert_eq!(select("actions/cache", &json!({}), &jdks), None);
}
