// SPDX-License-Identifier: GPL-3.0-only
use crate::calloop_errors::find_stored_calloop_errors;
use crate::clippy_config::clippy_config_report;
use crate::comments::comment_report;
use crate::copy_catalogs::copy_report;
use crate::crate_manifests::crate_report;
use crate::device_words::{CORE_DEVICE_WORD_RULES, PLATFORM_DEVICE_WORD_RULES};
use crate::doc_tests::doc_test_report;
use crate::documents::document_report;
use crate::enum_value_lists::hand_written_value_lists;
use crate::error::Error;
use crate::findings::{Finding, Report};
use crate::languages::RUST;
use crate::metadata::{ExternPreludes, Workspaces};
use crate::modules::{Crate, Source, Sources};
use crate::names::{RepositoryNames, sources_by_module};
use crate::python_place::{PYTHON_DIRECTORY, python_place_report};
use crate::renderer_test_fixtures::RENDERER_TEST_RULES;
use crate::repository_files::{FileKind, RepositoryFile, unknown_kind_report};
use crate::rules::{file_findings, missing_forbid};
use crate::test_hooks::test_hook_report;
use lavashell_enum_values::enum_with_values;
use std::fmt;
use std::path::{Path, PathBuf};

pub struct CrateRule {
    pub root: &'static str,
    pub findings: fn(&Crate<'_>) -> Result<Vec<Finding>, Error>,
}

const CRATE_RULES: [CrateRule; 3] = [
    RENDERER_TEST_RULES,
    CORE_DEVICE_WORD_RULES,
    PLATFORM_DEVICE_WORD_RULES,
];

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
    pub enum RuleSet {
        Rust,
        FileKind,
        PythonPlace,
        Comment,
        Document,
        Crate,
        ClippyConfig,
        DocTest,
        Copy,
        TestHook,
    }

    pub const ALL;
}

pub struct Repository<'repository> {
    pub files: &'repository [RepositoryFile],
    pub root: &'repository Path,
    pub nested_directories: &'repository [PathBuf],
    pub workspaces: &'repository Workspaces<'repository>,
    pub sources: &'repository Sources,
}

impl RuleSet {
    pub fn report(self, repository: &Repository<'_>) -> Result<Report, Error> {
        let Repository {
            files,
            root,
            nested_directories,
            workspaces,
            sources,
        } = *repository;
        match self {
            Self::Rust => rust_report(
                sources,
                &workspaces.crate_roots(),
                &workspaces.extern_preludes()?,
            ),
            Self::FileKind => Ok(unknown_kind_report(files)),
            Self::PythonPlace => Ok(python_place_report(files, &root.join(PYTHON_DIRECTORY))),
            Self::Comment => comment_report(files),
            Self::Document => Ok(document_report(files, root)),
            Self::Crate => crate_report(root, nested_directories),
            Self::ClippyConfig => clippy_config_report(files, root),
            Self::DocTest => Ok(doc_test_report(workspaces)),
            Self::Copy => copy_report(files, root),
            Self::TestHook => test_hook_report(workspaces, sources),
        }
    }
}

impl fmt::Display for RuleSet {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Rust => "Rust source rules",
            Self::FileKind => "file kind rules",
            Self::PythonPlace => "Python place rules",
            Self::Comment => "comment rules",
            Self::Document => "document rules",
            Self::Crate => "crate rules",
            Self::ClippyConfig => "clippy configuration rules",
            Self::DocTest => "doc test rules",
            Self::Copy => "copy rules",
            Self::TestHook => "test hook rules",
        })
    }
}

pub fn rust_report(
    sources: &Sources,
    crate_roots: &[PathBuf],
    extern_preludes: &ExternPreludes,
) -> Result<Report, Error> {
    let mut findings = Vec::new();
    for source in sources.values() {
        findings.extend(file_findings(source).map_err(|error| Error::ParseSource {
            path: source.path.clone(),
            source: error,
        })?);
    }
    let crates = (crate_roots.iter())
        .map(|root| Crate::read(root, sources))
        .collect::<Result<Vec<_>, Error>>()?;
    let modules = sources_by_module(sources, &crates);
    let names = RepositoryNames::read(extern_preludes, &modules)?;
    findings.extend(hand_written_value_lists(&names, &modules));
    findings.extend(find_stored_calloop_errors(&names, &modules));
    for crate_files in &crates {
        let root = &crate_files.root.path;
        findings.extend(
            missing_forbid(crate_files).map_err(|source| Error::ParseSource {
                path: root.clone(),
                source,
            })?,
        );
        for rule in CRATE_RULES.iter().filter(|rule| root.ends_with(rule.root)) {
            findings.extend((rule.findings)(crate_files)?);
        }
    }
    findings.sort_by(|first, second| (&first.path, first.line).cmp(&(&second.path, second.line)));
    Ok(Report {
        findings,
        checked: sources.len(),
    })
}

pub fn parse_rust_files(files: &[RepositoryFile]) -> Result<Sources, Error> {
    files
        .iter()
        .filter_map(|file| match &file.kind {
            Some(FileKind::Source { language, text }) if language.is(&RUST) => {
                Some(parse_source(&file.path, text))
            }
            _ => None,
        })
        .map(|source| source.map(|source| (source.path.clone(), source)))
        .collect()
}

fn parse_source(path: &Path, text: &str) -> Result<Source, Error> {
    let syntax = syn::parse_file(text).map_err(|source| Error::ParseSource {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(Source {
        path: path.to_path_buf(),
        syntax,
    })
}
