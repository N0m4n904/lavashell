// SPDX-License-Identifier: GPL-3.0-only
use crate::calloop_errors::StoredCalloopError;
use crate::clippy_config::ClippyConfigRule;
use crate::crate_manifests::CrateRule;
use crate::device_words::DeviceWord;
use crate::test_hooks::TestHook;
use std::fmt;
use std::path::PathBuf;

#[derive(Debug, PartialEq, Eq)]
pub enum Rule {
    WildcardBinding,
    SilencedLint,
    BoolOutcome,
    MissingForbid,
    IgnoredTest,
    PanickingTest,
    ErasedError,
    StoredCalloopError(StoredCalloopError),
    HandWrittenEnumValues { enum_name: String },
    ProbeFamilyLiteral { family: String },
    PixelSizeInTest,
    DeviceWord { name: String, word: DeviceWord },
    Comment,
    DocCodeBlock,
    Document { allowed: &'static [&'static str] },
    UnknownFileKind,
    PythonOutsidePlace { directory: &'static str },
    Crate(CrateRule),
    ClippyConfig(ClippyConfigRule),
    NoCopyCatalogs,
    CopyColumns,
    DuplicateCopyKey { key: String },
    EmptyCopy { key: String },
    CopyPunctuation { key: String },
    TestHook(TestHook),
}

impl fmt::Display for Rule {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WildcardBinding => formatter.write_str(
                "bind the value to a name that says why it is not needed, never to `_`",
            ),
            Self::SilencedLint => formatter.write_str(
                "never allow, expect or lower a lint with an attribute, fix what it reports",
            ),
            Self::BoolOutcome => formatter.write_str(
                "report the outcome as an enum named for its meanings or as an error variant, never as `Ok(bool)`",
            ),
            Self::MissingForbid => formatter.write_str(
                "the crate has no unsafe code and must start with `#![forbid(unsafe_code)]`",
            ),
            Self::IgnoredTest => formatter.write_str(
                "run the test and fail it where it lacks a capability, never mark it `#[ignore]`",
            ),
            Self::PanickingTest => formatter.write_str(
                "match the error that the code returns, never mark the test `#[should_panic]`",
            ),
            Self::ErasedError => formatter.write_str(
                "report a failure as the error enum of the crate, never as a `String` or a boxed `dyn Error`",
            ),
            Self::StoredCalloopError(rule) => fmt::Display::fmt(rule, formatter),
            Self::HandWrittenEnumValues { enum_name } => write!(
                formatter,
                "list every value of {enum_name} with `{enum_name}::ALL`, which `enum_with_values!` derives from the declaration. The check rejects a list written by hand",
            ),
            Self::ProbeFamilyLiteral { family } => write!(
                formatter,
                "name the probe font family with `PROBE_FAMILY`, never with a `\"{family}\"` literal",
            ),
            Self::PixelSizeInTest => formatter.write_str(
                "size a test surface with a `TestSurface` value and its `pixel_size()`, never with `PixelSize::new`",
            ),
            Self::DeviceWord { name, word } => write!(
                formatter,
                "rename `{name}` so it does not contain the word {word}. Apps of every kind use the crate. Name a gesture as a press, a release or an activation",
            ),
            Self::Comment => formatter.write_str(concat!(
                "remove the comment or documentation attribute. The only comments allowed are an ",
                "SPDX license header on the first line, a `// SAFETY:` comment above unsafe code, ",
                "a `# Safety` section of an unsafe fn or trait and a comment that is one URL",
            )),
            Self::DocCodeBlock => formatter.write_str(concat!(
                "remove the code block from the `# Safety` section. The manifest of every library ",
                "sets `doctest = false`, so rustdoc never runs a code block in a doc comment",
            )),
            Self::Document { allowed } => write!(
                formatter,
                "remove the document. The only documents allowed are {} at the root of the repository",
                allowed.join(" and "),
            ),
            Self::UnknownFileKind => formatter.write_str(
                "add the kind of this file to the file kinds of the source rules, or remove the file",
            ),
            Self::PythonOutsidePlace { directory } => write!(
                formatter,
                "the source rules allow Python files only directly in {directory}. Move the file there or rewrite it in Rust",
            ),
            Self::Crate(rule) => fmt::Display::fmt(rule, formatter),
            Self::ClippyConfig(rule) => fmt::Display::fmt(rule, formatter),
            Self::NoCopyCatalogs => formatter.write_str(
                "the copy rules found no catalog at examples/<example>/copy/<area>.en.tsv",
            ),
            Self::CopyColumns => {
                formatter.write_str("give the copy row a key and a value, separated by one tab")
            }
            Self::DuplicateCopyKey { key } => {
                write!(formatter, "give the copy key {key} to one row only")
            }
            Self::EmptyCopy { key } => write!(formatter, "write the copy of the key {key}"),
            Self::CopyPunctuation { key } => write!(
                formatter,
                "remove the semicolon, em dash or en dash from the copy of the key {key}",
            ),
            Self::TestHook(hook) => fmt::Display::fmt(hook, formatter),
        }
    }
}

impl From<StoredCalloopError> for Rule {
    fn from(rule: StoredCalloopError) -> Self {
        Self::StoredCalloopError(rule)
    }
}

impl From<TestHook> for Rule {
    fn from(hook: TestHook) -> Self {
        Self::TestHook(hook)
    }
}

impl From<CrateRule> for Rule {
    fn from(rule: CrateRule) -> Self {
        Self::Crate(rule)
    }
}

impl From<ClippyConfigRule> for Rule {
    fn from(rule: ClippyConfigRule) -> Self {
        Self::ClippyConfig(rule)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Finding {
    pub path: PathBuf,
    pub line: Option<usize>,
    pub rule: Rule,
}

#[derive(Debug, Default)]
pub struct Report {
    pub findings: Vec<Finding>,
    pub checked: usize,
}
