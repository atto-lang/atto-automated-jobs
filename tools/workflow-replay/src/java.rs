//! Chooses the Java of a job among those that the caller installed.

use crate::plan::text;
use serde_json::Value;
use std::{fs, path::Path};

/// The name a job's Java has in `--jdk NAME=DIR`, and the version it asks for.
/// GraalVM has its own version next to the one of Java, so both are in the name.
fn wanted(action: &str, with: &Value) -> Option<(String, String)> {
    let java = text(&with["java-version"]);
    let distribution = match action {
        "actions/setup-java" => text(&with["distribution"]),
        "graalvm/setup-graalvm" => match text(&with["version"]).as_str() {
            "" => "graalvm".into(),
            version => format!("graalvm-{version}"),
        },
        _ => return None,
    };
    let major = java.split('.').next().unwrap_or_default();
    Some((format!("{distribution}-{major}"), java))
}

/// The step that stands for a setup action: it selects an installed Java, or fails
/// and says which one is missing. None if the action does not set up Java.
pub fn select(action: &str, with: &Value, jdks: &[(String, String)]) -> Option<String> {
    let (name, java) = wanted(action, with)?;
    let fail = |why: String| Some(format!("echo '{}'; exit 1\n", why.replace('\'', "")));
    let Some((_, dir)) = jdks.iter().find(|(known, _)| *known == name) else {
        return fail(format!("no --jdk {name}=DIR was given"));
    };
    match installed(Path::new(dir)) {
        Some(found) if found == java || found.starts_with(&format!("{java}.")) => {}
        found => {
            let found = found.unwrap_or("no Java".into());
            return fail(format!("{name}: wanted {java}, found {found} in {dir}"));
        }
    }
    let graal = if action == "graalvm/setup-graalvm" {
        format!("echo 'GRAALVM_HOME={dir}' >> \"$GITHUB_ENV\"\n")
    } else {
        String::new()
    };
    Some(format!(
        "echo 'JAVA_HOME={dir}' >> \"$GITHUB_ENV\"\n{graal}echo '{dir}/bin' >> \"$GITHUB_PATH\"\n"
    ))
}

/// The version in the `release` file that every JDK carries.
fn installed(dir: &Path) -> Option<String> {
    let release = fs::read_to_string(dir.join("release")).ok()?;
    let version = release
        .lines()
        .find_map(|line| line.strip_prefix("JAVA_VERSION="))?;
    Some(version.trim_matches('"').into())
}
