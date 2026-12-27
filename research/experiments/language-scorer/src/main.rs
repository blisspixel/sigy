mod intervals;
mod judge_records;
mod judge_scoring;
mod metrics;
mod paired;
mod quote_review;
mod records;
mod scoring;
mod selection;
mod term_recall;
mod translation_metric;
mod translation_records;
mod translation_scoring;

#[cfg(test)]
mod judge_tests;
#[cfg(test)]
mod term_recall_tests;
#[cfg(test)]
mod translation_tests;

#[cfg(test)]
mod tests;

use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::process::ExitCode;

use serde::Serialize;

use selection::{Partition, Selection, is_sha256, sha256};

const MAX_ARTIFACT_BYTES: u64 = 2 * 1024 * 1024;
const MAX_DIAGNOSTIC_BYTES: usize = 512;
const USAGE: &str = "usage: scorer-probe quote-review STUDY STUDY_SHA256\n       scorer-probe selection MANIFEST calibration|holdout\n       scorer-probe score MANIFEST calibration|holdout REFERENCES REFERENCES_SHA256 CANDIDATES CANDIDATES_SHA256 [--seed SEED]\n       scorer-probe compare MANIFEST calibration|holdout REFERENCES REFERENCES_SHA256 CANDIDATES_A CANDIDATES_A_SHA256 CANDIDATES_B CANDIDATES_B_SHA256 [--seed SEED]\n       scorer-probe term-recall MANIFEST calibration|holdout REFERENCES REFERENCES_SHA256 CANDIDATES CANDIDATES_SHA256 TERMS TERMS_SHA256\n       scorer-probe term-compare MANIFEST calibration|holdout REFERENCES REFERENCES_SHA256 CANDIDATES_A CANDIDATES_A_SHA256 CANDIDATES_B CANDIDATES_B_SHA256 TERMS TERMS_SHA256 [--seed SEED]\n       scorer-probe mt-score MANIFEST calibration|holdout REFERENCES REFERENCES_SHA256 CANDIDATES CANDIDATES_SHA256 [--seed SEED]\n       scorer-probe judge-inputs MANIFEST CONTROLS CONTROLS_SHA256\n       scorer-probe judge-score MANIFEST CONTROLS CONTROLS_SHA256 JUDGMENTS JUDGMENTS_SHA256\nAll files are local JSON. Selection mappings and score output are evaluator-only.";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("scorer-probe: {}", diagnostic(&error));
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    if let [command, study, digest] = arguments.as_slice()
        && command == "quote-review"
    {
        let digest = digest.to_str().ok_or("study digest is not UTF-8")?;
        return output(&quote_review::score(&read_pinned(
            Path::new(study),
            digest,
        )?)?);
    }
    if arguments
        .first()
        .is_some_and(|command| command == "judge-inputs" || command == "judge-score")
    {
        return run_judge(&arguments);
    }
    if arguments
        .first()
        .is_some_and(|command| command == "compare")
    {
        return run_compare(&arguments);
    }
    if arguments
        .first()
        .is_some_and(|command| command == "term-recall" || command == "term-compare")
    {
        return run_terms(&arguments);
    }
    let (positional, seed) = parse_optional_seed(&arguments)?;
    match positional {
        [command, manifest, partition] if command == "selection" => {
            let selection = Selection::from_frozen_bytes(&read_bounded(Path::new(manifest))?)?;
            let partition = Partition::parse(partition.to_str().ok_or("partition is not UTF-8")?)?;
            output(&selection.inventory(partition))
        }
        [
            command,
            manifest,
            partition,
            references,
            reference_digest,
            candidates,
            candidate_digest,
        ] if command == "score" || command == "mt-score" => {
            let selection = Selection::from_frozen_bytes(&read_bounded(Path::new(manifest))?)?;
            let partition = Partition::parse(partition.to_str().ok_or("partition is not UTF-8")?)?;
            let reference_digest = reference_digest
                .to_str()
                .ok_or("reference digest is not UTF-8")?;
            let candidate_digest = candidate_digest
                .to_str()
                .ok_or("candidate digest is not UTF-8")?;
            let references = read_pinned(Path::new(references), reference_digest)?;
            let candidates = read_pinned(Path::new(candidates), candidate_digest)?;
            if command == "mt-score" {
                return score_translation(
                    &selection,
                    partition,
                    &references,
                    &candidates,
                    reference_digest,
                    candidate_digest,
                    seed,
                );
            }
            let validated = records::validate(
                &selection,
                partition,
                parse_references(&references)?,
                parse_candidates(&candidates)?,
            )?;
            let report = match seed {
                Some(custom) => scoring::score_with_seed(
                    &selection,
                    partition,
                    validated,
                    reference_digest.into(),
                    candidate_digest.into(),
                    custom,
                )?,
                None => scoring::score(
                    &selection,
                    partition,
                    validated,
                    reference_digest.into(),
                    candidate_digest.into(),
                )?,
            };
            output(&report)
        }
        _ => Err(USAGE.into()),
    }
}

fn parse_optional_seed(
    arguments: &[std::ffi::OsString],
) -> Result<(&[std::ffi::OsString], Option<u64>), String> {
    if let [rest @ .., flag, value] = arguments
        && flag == "--seed"
    {
        let text = value.to_str().ok_or("seed is not UTF-8")?;
        let seed = text
            .parse::<u64>()
            .map_err(|_| "seed must be an unsigned 64-bit integer")?;
        return Ok((rest, Some(seed)));
    }
    Ok((arguments, None))
}

fn run_compare(arguments: &[std::ffi::OsString]) -> Result<(), String> {
    let (positional, seed) = parse_optional_seed(arguments)?;
    let [
        command,
        manifest,
        partition,
        references,
        reference_digest,
        first_path,
        first_digest_arg,
        second_path,
        second_digest_arg,
    ] = positional
    else {
        return Err(USAGE.into());
    };
    if command != "compare" {
        return Err(USAGE.into());
    }
    let selection = Selection::from_frozen_bytes(&read_bounded(Path::new(manifest))?)?;
    let partition = Partition::parse(partition.to_str().ok_or("partition is not UTF-8")?)?;
    let reference_digest = reference_digest
        .to_str()
        .ok_or("reference digest is not UTF-8")?;
    let first_digest = first_digest_arg
        .to_str()
        .ok_or("candidate A digest is not UTF-8")?;
    let second_digest = second_digest_arg
        .to_str()
        .ok_or("candidate B digest is not UTF-8")?;
    let references_bytes = read_pinned(Path::new(references), reference_digest)?;
    let first_bytes = read_pinned(Path::new(first_path), first_digest)?;
    let second_bytes = read_pinned(Path::new(second_path), second_digest)?;
    let parsed_refs = parse_references(&references_bytes)?;
    let validated_first = records::validate(
        &selection,
        partition,
        parsed_refs.clone(),
        parse_candidates(&first_bytes)?,
    )?;
    let validated_second = records::validate(
        &selection,
        partition,
        parsed_refs,
        parse_candidates(&second_bytes)?,
    )?;
    output(&paired::compare(
        &selection,
        partition,
        &validated_first,
        &validated_second,
        paired::PairedDigests {
            reference: reference_digest.into(),
            first_candidate: first_digest.into(),
            second_candidate: second_digest.into(),
        },
        seed.unwrap_or(intervals::DEFAULT_BOOTSTRAP_SEED),
    )?)
}

fn run_terms(arguments: &[std::ffi::OsString]) -> Result<(), String> {
    let (positional, seed) = parse_optional_seed(arguments)?;
    match positional {
        [
            command,
            manifest,
            partition,
            references,
            ref_digest,
            candidates,
            cand_digest,
            terms,
            terms_digest,
        ] if command == "term-recall" && seed.is_none() => run_term_recall(&[
            manifest,
            partition,
            references,
            ref_digest,
            candidates,
            cand_digest,
            terms,
            terms_digest,
        ]),
        [
            command,
            manifest,
            partition,
            references,
            ref_digest,
            first_path,
            first_digest,
            second_path,
            second_digest,
            terms,
            terms_digest,
        ] if command == "term-compare" => run_term_compare(
            &[
                manifest,
                partition,
                references,
                ref_digest,
                first_path,
                first_digest,
                second_path,
                second_digest,
                terms,
                terms_digest,
            ],
            seed,
        ),
        _ => Err(USAGE.into()),
    }
}

fn load_terms(
    partition: Partition,
    path: &std::ffi::OsString,
    digest_arg: &std::ffi::OsString,
) -> Result<(term_recall::ValidatedTerms, String), String> {
    let digest = digest_arg.to_str().ok_or("terms digest is not UTF-8")?;
    let bytes = read_pinned(Path::new(path), digest)?;
    let parsed: term_recall::TermSet =
        serde_json::from_slice(&bytes).map_err(|_| "invalid term-set JSON")?;
    Ok((
        term_recall::validate_terms(partition, parsed)?,
        digest.into(),
    ))
}

fn run_term_recall(args: &[&std::ffi::OsString; 8]) -> Result<(), String> {
    let selection = Selection::from_frozen_bytes(&read_bounded(Path::new(args[0]))?)?;
    let partition = Partition::parse(args[1].to_str().ok_or("partition is not UTF-8")?)?;
    let ref_digest = args[3].to_str().ok_or("reference digest is not UTF-8")?;
    let cand_digest = args[5].to_str().ok_or("candidate digest is not UTF-8")?;
    let ref_bytes = read_pinned(Path::new(args[2]), ref_digest)?;
    let cand_bytes = read_pinned(Path::new(args[4]), cand_digest)?;
    let validated = records::validate(
        &selection,
        partition,
        parse_references(&ref_bytes)?,
        parse_candidates(&cand_bytes)?,
    )?;
    let (validated_terms, terms_digest) = load_terms(partition, args[6], args[7])?;
    output(&term_recall::score_terms(
        &selection,
        partition,
        &validated,
        &validated_terms,
        term_recall::TermScoreDigests {
            references: ref_digest.into(),
            candidates: cand_digest.into(),
            terms: terms_digest,
        },
    )?)
}

fn run_term_compare(args: &[&std::ffi::OsString; 10], seed: Option<u64>) -> Result<(), String> {
    let selection = Selection::from_frozen_bytes(&read_bounded(Path::new(args[0]))?)?;
    let partition = Partition::parse(args[1].to_str().ok_or("partition is not UTF-8")?)?;
    let ref_digest = args[3].to_str().ok_or("reference digest is not UTF-8")?;
    let first_digest = args[5].to_str().ok_or("candidate A digest is not UTF-8")?;
    let second_digest = args[7].to_str().ok_or("candidate B digest is not UTF-8")?;
    let ref_bytes = read_pinned(Path::new(args[2]), ref_digest)?;
    let first_bytes = read_pinned(Path::new(args[4]), first_digest)?;
    let second_bytes = read_pinned(Path::new(args[6]), second_digest)?;
    let parsed_refs = parse_references(&ref_bytes)?;
    let validated_first = records::validate(
        &selection,
        partition,
        parsed_refs.clone(),
        parse_candidates(&first_bytes)?,
    )?;
    let validated_second = records::validate(
        &selection,
        partition,
        parsed_refs,
        parse_candidates(&second_bytes)?,
    )?;
    let (validated_terms, terms_digest) = load_terms(partition, args[8], args[9])?;
    output(&term_recall::compare_terms(
        &selection,
        partition,
        &validated_first,
        &validated_second,
        &validated_terms,
        term_recall::TermCompareDigests {
            references: ref_digest.into(),
            first_candidate: first_digest.into(),
            second_candidate: second_digest.into(),
            terms: terms_digest,
        },
        seed.unwrap_or(intervals::DEFAULT_BOOTSTRAP_SEED),
    )?)
}

fn run_judge(arguments: &[std::ffi::OsString]) -> Result<(), String> {
    let [command, manifest, controls, control_digest, rest @ ..] = arguments else {
        return Err(USAGE.into());
    };
    let selection = Selection::from_frozen_bytes(&read_bounded(Path::new(manifest))?)?;
    let control_digest = control_digest
        .to_str()
        .ok_or("control digest is not UTF-8")?;
    let bytes = read_pinned(Path::new(controls), control_digest)?;
    let controls: judge_records::CalibrationSet =
        serde_json::from_slice(&bytes).map_err(|_| "invalid judge control JSON")?;
    match (command.to_str(), rest) {
        (Some("judge-inputs"), []) => output(&judge_scoring::inputs(
            &selection,
            &controls,
            control_digest,
        )?),
        (Some("judge-score"), [judgments, judgment_digest]) => {
            let judgment_digest = judgment_digest
                .to_str()
                .ok_or("judgment digest is not UTF-8")?;
            let bytes = read_pinned(Path::new(judgments), judgment_digest)?;
            let judgments = serde_json::from_slice(&bytes).map_err(|_| "invalid judgment JSON")?;
            output(&judge_scoring::score(
                &selection,
                &controls,
                &judgments,
                control_digest,
                judgment_digest,
            )?)
        }
        _ => Err(USAGE.into()),
    }
}

fn score_translation(
    selection: &Selection,
    partition: Partition,
    references: &[u8],
    candidates: &[u8],
    reference_digest: &str,
    candidate_digest: &str,
    seed: Option<u64>,
) -> Result<(), String> {
    let validated = translation_records::validate(
        selection,
        partition,
        serde_json::from_slice(references).map_err(|_| "invalid translation reference JSON")?,
        serde_json::from_slice(candidates).map_err(|_| "invalid translation candidate JSON")?,
    )?;
    let report = match seed {
        Some(custom) => translation_scoring::score_with_seed(
            selection,
            partition,
            validated,
            reference_digest.into(),
            candidate_digest.into(),
            custom,
        )?,
        None => translation_scoring::score(
            selection,
            partition,
            validated,
            reference_digest.into(),
            candidate_digest.into(),
        )?,
    };
    output(&report)
}

fn read_bounded(path: &Path) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|_| "cannot open input file")?;
    if !file
        .metadata()
        .map_err(|_| "cannot read input file metadata")?
        .is_file()
    {
        return Err("input must be a regular local file".into());
    }
    read_limited(file)
}

fn read_limited(reader: impl Read) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_ARTIFACT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot read input file")?;
    if bytes.len() as u64 > MAX_ARTIFACT_BYTES {
        return Err("input exceeds 2 MiB limit".into());
    }
    Ok(bytes)
}

fn read_pinned(path: &Path, digest: &str) -> Result<Vec<u8>, String> {
    if !is_sha256(digest) {
        return Err("expected digest must be 64 lowercase SHA-256 hex characters".into());
    }
    let bytes = read_bounded(path)?;
    verify_digest(&bytes, digest)?;
    Ok(bytes)
}

fn verify_digest(bytes: &[u8], digest: &str) -> Result<(), String> {
    if !is_sha256(digest) || sha256(bytes) != digest {
        return Err("input bytes do not match supplied immutable artifact digest".into());
    }
    Ok(())
}

fn output(value: &impl Serialize) -> Result<(), String> {
    let mut output = std::io::stdout().lock();
    serde_json::to_writer_pretty(&mut output, value).map_err(|_| "cannot write output JSON")?;
    writeln!(output).map_err(|_| "cannot finish output JSON".to_owned())
}

fn parse_references(bytes: &[u8]) -> Result<records::References, String> {
    serde_json::from_slice(bytes).map_err(|_| "invalid reference JSON".to_owned())
}

fn parse_candidates(bytes: &[u8]) -> Result<records::Candidates, String> {
    serde_json::from_slice(bytes).map_err(|_| "invalid candidate JSON".to_owned())
}

fn diagnostic(message: &str) -> String {
    message
        .chars()
        .flat_map(char::escape_default)
        .take(MAX_DIAGNOSTIC_BYTES)
        .collect()
}
