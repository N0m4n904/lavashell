// SPDX-License-Identifier: GPL-3.0-only
use super::{Failure, findings_of};
use crate::clippy_config::{ClippyConfigRule, PERMITTED_NESTED_CRATES, clippy_config_report};
use crate::error::Error;
use crate::findings::Rule;
use crate::repository_files::read_repository_files;

const ROOT_CONFIG: &str = concat!(
    "# SPDX-License-Identifier: GPL-3.0-only\n",
    "disallowed-methods = [\n",
    "    { path = \"std::thread::sleep\", reason = \"block on the event\" },\n",
    "]\n",
    "disallowed-types = [\n",
    "    { path = \"std::sync::Mutex\", reason = \"use actors\" },\n",
    "]\n",
);

const SYNCED_NESTED: &str = concat!(
    "# SPDX-License-Identifier: GPL-3.0-only\n",
    "disallowed-methods = [\n",
    "    { path = \"std::thread::sleep\", reason = \"block on the event\" },\n",
    "]\n",
);

fn valid_files() -> Vec<(String, String)> {
    std::iter::once(("clippy.toml".to_owned(), ROOT_CONFIG.to_owned()))
        .chain(
            PERMITTED_NESTED_CRATES
                .iter()
                .map(|directory| (format!("{directory}/clippy.toml"), SYNCED_NESTED.to_owned())),
        )
        .collect()
}

fn clippy_findings(files: &[(String, String)]) -> Result<Vec<(String, Rule)>, Failure> {
    let borrowed: Vec<_> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    Ok(findings_of(&borrowed, |root| {
        clippy_config_report(&read_repository_files(root)?, root)
    })?
    .into_iter()
    .map(|(path, _, rule)| (path, rule))
    .collect())
}

#[test]
fn root_and_synced_permitted_nested_configuration_pass() -> Result<(), Failure> {
    assert_eq!(clippy_findings(&valid_files())?, []);
    Ok(())
}

#[test]
fn missing_root_configuration_is_reported() -> Result<(), Failure> {
    let files = vec![(
        "crates/lavashell-actor/clippy.toml".to_owned(),
        SYNCED_NESTED.to_owned(),
    )];
    assert_eq!(
        clippy_findings(&files)?,
        [(
            "clippy.toml".to_owned(),
            Rule::ClippyConfig(ClippyConfigRule::MissingRootConfiguration)
        )]
    );
    Ok(())
}

#[test]
fn stale_permitted_nested_crate_without_configuration_is_reported() -> Result<(), Failure> {
    let mut files = valid_files();
    files.retain(|(path, _)| path != "crates/lavashell-actor/clippy.toml");
    assert_eq!(
        clippy_findings(&files)?,
        [(
            "crates/lavashell-actor/clippy.toml".to_owned(),
            Rule::ClippyConfig(ClippyConfigRule::StalePermittedCrate)
        )]
    );
    Ok(())
}

#[test]
fn nested_configuration_in_an_unpermitted_crate_is_reported() -> Result<(), Failure> {
    let mut files = valid_files();
    files.push((
        "crates/lavashell-vulkan/clippy.toml".to_owned(),
        SYNCED_NESTED.to_owned(),
    ));
    files.push((
        "crates/lavashell-runtime/clippy.toml".to_owned(),
        SYNCED_NESTED.to_owned(),
    ));
    assert_eq!(
        clippy_findings(&files)?,
        [
            (
                "crates/lavashell-runtime/clippy.toml".to_owned(),
                Rule::ClippyConfig(ClippyConfigRule::NestedNotPermitted)
            ),
            (
                "crates/lavashell-vulkan/clippy.toml".to_owned(),
                Rule::ClippyConfig(ClippyConfigRule::NestedNotPermitted)
            ),
        ]
    );
    Ok(())
}

#[test]
fn hidden_clippy_configuration_is_reported_even_in_a_permitted_crate() -> Result<(), Failure> {
    let mut files = valid_files();
    files.push((
        "crates/lavashell-actor/.clippy.toml".to_owned(),
        SYNCED_NESTED.to_owned(),
    ));
    assert_eq!(
        clippy_findings(&files)?,
        [(
            "crates/lavashell-actor/.clippy.toml".to_owned(),
            Rule::ClippyConfig(ClippyConfigRule::NestedNotPermitted)
        )]
    );
    Ok(())
}

#[test]
fn nested_configuration_that_drifts_from_root_methods_is_reported() -> Result<(), Failure> {
    let drifted = "# SPDX-License-Identifier: GPL-3.0-only\ndisallowed-methods = []\n";
    let mut files = valid_files();
    for (path, text) in &mut files {
        if path == "crates/lavashell-actor/clippy.toml" {
            *text = drifted.to_owned();
        }
    }
    assert_eq!(
        clippy_findings(&files)?,
        [(
            "crates/lavashell-actor/clippy.toml".to_owned(),
            Rule::ClippyConfig(ClippyConfigRule::NestedDiffersFromRoot)
        )]
    );
    Ok(())
}

#[test]
fn nested_configuration_with_extra_keys_or_disallowed_types_is_reported() -> Result<(), Failure> {
    let extra_key = format!("{SYNCED_NESTED}cognitive-complexity-threshold = 50\n");
    let mut files = valid_files();
    for (path, text) in &mut files {
        if path == "crates/lavashell-actor/clippy.toml" {
            *text = extra_key.clone();
        } else if path == "crates/lavashell-platform/clippy.toml" {
            *text = ROOT_CONFIG.to_owned();
        }
    }
    assert_eq!(
        clippy_findings(&files)?,
        [
            (
                "crates/lavashell-actor/clippy.toml".to_owned(),
                Rule::ClippyConfig(ClippyConfigRule::NestedDiffersFromRoot)
            ),
            (
                "crates/lavashell-platform/clippy.toml".to_owned(),
                Rule::ClippyConfig(ClippyConfigRule::NestedDiffersFromRoot)
            ),
        ]
    );
    Ok(())
}

#[test]
fn cargo_config_setting_clippy_conf_dir_is_reported() -> Result<(), Failure> {
    let mut files = valid_files();
    files.push((
        ".cargo/config.toml".to_owned(),
        "[env]\nCLIPPY_CONF_DIR = \"crates/lavashell-actor\"\n".to_owned(),
    ));
    files.push((
        "crates/lavashell-vulkan/.cargo/config.toml".to_owned(),
        "[env]\nCLIPPY_CONF_DIR = { value = \"../lavashell-actor\", relative = true }\n".to_owned(),
    ));
    files.push((
        "crates/lavashell-runtime/.cargo/config".to_owned(),
        "[env]\nCLIPPY_CONF_DIR = \"../lavashell-actor\"\n".to_owned(),
    ));
    files.push((
        "crates/lavashell-core/.cargo/config.toml".to_owned(),
        "[env]\nRUST_LOG = \"info\"\n".to_owned(),
    ));
    assert_eq!(
        clippy_findings(&files)?,
        [
            (
                ".cargo/config.toml".to_owned(),
                Rule::ClippyConfig(ClippyConfigRule::ClippyConfDirOverride)
            ),
            (
                "crates/lavashell-runtime/.cargo/config".to_owned(),
                Rule::ClippyConfig(ClippyConfigRule::ClippyConfDirOverride)
            ),
            (
                "crates/lavashell-vulkan/.cargo/config.toml".to_owned(),
                Rule::ClippyConfig(ClippyConfigRule::ClippyConfDirOverride)
            ),
        ]
    );
    Ok(())
}

#[test]
fn malformed_clippy_configuration_returns_an_error() {
    let result = clippy_findings(&[(
        "clippy.toml".to_owned(),
        "disallowed-methods = [unclosed".to_owned(),
    )]);
    assert!(matches!(
        result,
        Err(Failure::Check(Error::ReadClippyConfig { .. }))
    ));
}

#[test]
fn banned_domain_vulkan_and_runtime_crates_are_never_permitted() {
    for banned in [
        "crates/lavashell-vulkan",
        "crates/lavashell-draw-vulkan",
        "crates/lavashell-renderer-vulkan",
        "crates/lavashell-runtime",
        "crates/lavashell-core",
        "crates/lavashell-renderer",
        "crates/lavashell-draw",
        "crates/lavashell-draw-gpu",
        "crates/lavashell-draw-webgpu",
        "crates/lavashell-wayland",
    ] {
        assert!(
            !PERMITTED_NESTED_CRATES.contains(&banned),
            "{banned} must not have a crate-local clippy.toml"
        );
    }
}
