//! Deterministic redacted Markdown and OKF v0.2 export with bounded offline verification (KM-04).

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    Error, Result,
    control::SourceView,
    knowledge::{TopicEdge, TopicProjectionView, TopicTimelineItem},
    library::Library,
    storage::validate_key,
};

#[cfg(test)]
mod tests;

/// Pinned OKF v0.2 specification commit verified in `research/37-knowledge-formats-and-temporal-memory.md`.
pub const OKF_SPEC_COMMIT: &str = "0b87c52c6ef999286c745e19998fdfcd03d5dbee";
/// Format tag emitted in exported OKF manifests and companion provenance.
pub const KNOWLEDGE_EXPORT_FORMAT: &str = "sigy-okf-v1";
/// OKF specification version targeted by generated frontmatter.
pub const OKF_SPEC_VERSION: &str = "0.2";

const MANIFEST_FILE: &str = "manifest.json";
const PROVENANCE_FILE: &str = "provenance.json";
const INDEX_MD_FILE: &str = "index.md";
const MAX_EXPORT_FILES: usize = 64;
const MAX_EXPORT_TOTAL_BYTES: u64 = 2 * 1024 * 1024;
const MAX_MANIFEST_BYTES: u64 = 256 * 1024;
const MAX_PROVENANCE_BYTES: u64 = 1024 * 1024;
const MAX_MARKDOWN_BYTES: u64 = 512 * 1024;
const MAX_YAML_FRONTMATTER_BYTES: usize = 16 * 1024;

/// Verified file inventory entry in an exported knowledge bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeExportFile {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
}

/// Scope metadata identifying the topic, projection generation, and cutoff boundary of an export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeExportScope {
    pub monitor_id: String,
    pub projection_generation: u64,
    pub cutoff_seq: u64,
    pub log_epoch: String,
    pub item_count: usize,
    pub edge_count: usize,
    pub truncated: bool,
    pub stale_after_restore: bool,
}

/// Root manifest written last during staged OKF bundle publication.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeExportManifest {
    pub format: String,
    pub okf_spec_version: String,
    pub okf_spec_commit: String,
    pub schema_version: u32,
    pub created_ms: i64,
    pub redacted: bool,
    pub catalog: bool,
    pub authority: String,
    pub note: String,
    pub scope: KnowledgeExportScope,
    pub files: Vec<KnowledgeExportFile>,
}

/// Companion provenance payload tying exported Markdown pages back to immutable source and claim IDs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeProvenance {
    pub format: String,
    pub okf_spec_version: String,
    pub okf_spec_commit: String,
    pub schema_version: u32,
    pub created_ms: i64,
    pub redacted: bool,
    pub scope: KnowledgeExportScope,
    pub sources: Vec<SourceView>,
    pub timeline: Vec<TopicTimelineItem>,
    pub edges: Vec<TopicEdge>,
}

/// Result returned by offline verification of an exported OKF bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifiedKnowledgeExport {
    pub manifest: KnowledgeExportManifest,
    pub verified_files: usize,
    pub verified_markdown_pages: usize,
    pub verified_sources: usize,
    pub total_bytes: u64,
}

struct StagingCleanup(Option<PathBuf>);

impl Drop for StagingCleanup {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

/// Export a deterministic, redacted OKF v0.2 Markdown + provenance bundle for one monitor topic (KM-04).
///
/// Writes into a private sibling staging directory (`manifest.json` last), syncs contents, and
/// publishes atomically onto a non-existent `destination`.
///
/// # Errors
/// Refuses existing destinations, symlinked parents, invalid monitor IDs, invalid cutoffs,
/// or IO/byte-budget failures.
pub fn export_knowledge_bundle(
    library: &Library,
    monitor_id: &str,
    destination: &Path,
    cutoff_seq: Option<u64>,
) -> Result<KnowledgeExportManifest> {
    validate_key(monitor_id, "monitor ID")?;
    ensure_fresh_destination(destination)?;

    let store = library.store();
    let topic = store.topic_projection(monitor_id, None, cutoff_seq)?;
    let monitor_view = store.monitor(monitor_id)?;
    let created_ms = topic
        .timeline
        .iter()
        .map(|item| item.time.catalog_committed_ms)
        .max()
        .unwrap_or(monitor_view.version.created_ms);

    let sources = load_topic_sources(library, &topic)?;
    let effective_cutoff = topic.cutoff_seq.unwrap_or(topic.latest_log_seq);
    let scope = KnowledgeExportScope {
        monitor_id: monitor_id.to_owned(),
        projection_generation: topic.generation,
        cutoff_seq: effective_cutoff,
        log_epoch: topic.log_epoch.clone(),
        item_count: topic.timeline.len(),
        edge_count: topic.edges.len(),
        truncated: topic.truncated,
        stale_after_restore: topic.stale_after_restore,
    };

    let provenance = KnowledgeProvenance {
        format: KNOWLEDGE_EXPORT_FORMAT.to_owned(),
        okf_spec_version: OKF_SPEC_VERSION.to_owned(),
        okf_spec_commit: OKF_SPEC_COMMIT.to_owned(),
        schema_version: crate::storage::SCHEMA_VERSION,
        created_ms,
        redacted: true,
        scope: scope.clone(),
        sources,
        timeline: topic.timeline.clone(),
        edges: topic.edges.clone(),
    };

    let topic_relpath = format!("topics/{monitor_id}.md");
    let topic_md = render_topic_markdown(monitor_id, &monitor_view.version.spec.name, &provenance)?;
    let index_md = render_index_markdown(monitor_id, &topic_relpath, &provenance)?;
    let prov_bytes = serde_json::to_vec_pretty(&provenance)?;
    if prov_bytes.len() as u64 > MAX_PROVENANCE_BYTES {
        return Err(Error::InvalidInput("knowledge provenance exceeds ceiling"));
    }

    let stage_dir = make_staging_dir(destination, created_ms)?;
    let mut cleanup = StagingCleanup(Some(stage_dir.clone()));

    let mut files = Vec::new();
    let mut total_bytes = 0_u64;

    let (idx_len, idx_sha) =
        write_private_file(&stage_dir.join(INDEX_MD_FILE), index_md.as_bytes())?;
    push_file_entry(
        &mut files,
        &mut total_bytes,
        INDEX_MD_FILE.to_owned(),
        idx_len,
        idx_sha,
    )?;

    create_private_dir(&stage_dir.join("topics"))?;
    let (topic_len, topic_sha) =
        write_private_file(&stage_dir.join(&topic_relpath), topic_md.as_bytes())?;
    push_file_entry(
        &mut files,
        &mut total_bytes,
        topic_relpath,
        topic_len,
        topic_sha,
    )?;

    let (prov_len, prov_sha) = write_private_file(&stage_dir.join(PROVENANCE_FILE), &prov_bytes)?;
    push_file_entry(
        &mut files,
        &mut total_bytes,
        PROVENANCE_FILE.to_owned(),
        prov_len,
        prov_sha,
    )?;

    files.sort_by(|a, b| a.path.cmp(&b.path));
    let manifest = KnowledgeExportManifest {
        format: KNOWLEDGE_EXPORT_FORMAT.to_owned(),
        okf_spec_version: OKF_SPEC_VERSION.to_owned(),
        okf_spec_commit: OKF_SPEC_COMMIT.to_owned(),
        schema_version: crate::storage::SCHEMA_VERSION,
        created_ms,
        redacted: true,
        catalog: false,
        authority: "none".to_owned(),
        note: "Self-contained redacted OKF v0.2 topic export. Hashes verify structure and byte identity, not semantic truth or remote trust.".to_owned(),
        scope,
        files,
    };
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
    if manifest_bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(Error::InvalidInput("knowledge manifest exceeds ceiling"));
    }
    write_private_file(&stage_dir.join(MANIFEST_FILE), &manifest_bytes)?;
    crate::library::sync_dir(&stage_dir.join("topics"))?;
    crate::library::sync_dir(&stage_dir)?;

    ensure_fresh_destination(destination)?;
    fs::rename(&stage_dir, destination)?;
    cleanup.0 = None;
    crate::library::sync_parent_dir(destination)?;
    Ok(manifest)
}

/// Verify an exported OKF bundle offline without opening a catalog or making network requests (KM-04).
///
/// Enforces bounded read ceilings, rejects symlinks/reparse points and path traversal, checks exact
/// SHA-256 hashes, validates YAML frontmatter and pinned OKF commit, and refuses executable or
/// remote-fetch directives.
///
/// # Errors
/// Fails closed on any missing/extra file, hash mismatch, malformed frontmatter, or unsafe content.
pub fn verify_knowledge_export(bundle_dir: &Path) -> Result<VerifiedKnowledgeExport> {
    crate::library::reject_symlink(bundle_dir)?;
    let meta = fs::symlink_metadata(bundle_dir)
        .map_err(|_| Error::InvalidInput("knowledge bundle directory missing"))?;
    if !meta.is_dir() {
        return Err(Error::InvalidInput(
            "knowledge bundle path is not a directory",
        ));
    }

    let manifest_path = bundle_dir.join(MANIFEST_FILE);
    crate::library::reject_link(&manifest_path)?;
    let manifest_bytes = read_capped(&manifest_path, MAX_MANIFEST_BYTES)?;
    let manifest: KnowledgeExportManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|_| Error::InvalidInput("knowledge bundle manifest is malformed"))?;

    validate_manifest_header(&manifest)?;
    let actual_files = inventory_export_files(bundle_dir)?;
    let mut expected_map = BTreeMap::new();
    for entry in &manifest.files {
        validate_export_relpath(&entry.path, &manifest.scope.monitor_id)?;
        if expected_map.insert(entry.path.clone(), entry).is_some() {
            return Err(Error::InvalidInput("duplicate file in knowledge manifest"));
        }
    }
    let expected_set: BTreeSet<String> = expected_map.keys().cloned().collect();
    if actual_files != expected_set {
        return Err(Error::InvalidInput(
            "knowledge bundle files do not match manifest inventory",
        ));
    }

    let mut total_bytes = 0_u64;
    let mut verified_markdown_pages = 0_usize;
    for entry in &manifest.files {
        let full = bundle_dir.join(&entry.path);
        let cap = if entry.path == PROVENANCE_FILE {
            MAX_PROVENANCE_BYTES
        } else {
            MAX_MARKDOWN_BYTES
        };
        let bytes = read_capped(&full, cap)?;
        let len = u64::try_from(bytes.len()).map_err(|_| Error::InvalidInput("file length"))?;
        let sha = sha256_hex(&bytes);
        if len != entry.bytes || sha != entry.sha256 {
            return Err(Error::InvalidInput("knowledge bundle file hash mismatch"));
        }
        total_bytes = total_bytes
            .checked_add(len)
            .ok_or(Error::InvalidInput("knowledge bundle size overflow"))?;
        if total_bytes > MAX_EXPORT_TOTAL_BYTES {
            return Err(Error::InvalidInput("knowledge bundle exceeds byte limit"));
        }
        if Path::new(&entry.path)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
        {
            let text = std::str::from_utf8(&bytes)
                .map_err(|_| Error::InvalidInput("knowledge markdown is not UTF-8"))?;
            validate_markdown_page(text, &entry.path, &manifest, &expected_set)?;
            verified_markdown_pages = verified_markdown_pages.saturating_add(1);
        }
    }

    let prov_bytes = read_capped(&bundle_dir.join(PROVENANCE_FILE), MAX_PROVENANCE_BYTES)?;
    let provenance: KnowledgeProvenance = serde_json::from_slice(&prov_bytes)
        .map_err(|_| Error::InvalidInput("knowledge bundle provenance is malformed"))?;
    validate_provenance_alignment(&manifest, &provenance)?;

    Ok(VerifiedKnowledgeExport {
        verified_files: manifest.files.len(),
        verified_markdown_pages,
        verified_sources: provenance.sources.len(),
        total_bytes,
        manifest,
    })
}

fn load_topic_sources(library: &Library, topic: &TopicProjectionView) -> Result<Vec<SourceView>> {
    let mut source_ids = BTreeSet::new();
    for item in &topic.timeline {
        if let Some(id) = &item.source_revision {
            source_ids.insert(id.clone());
        }
    }
    let mut sources = Vec::new();
    for id in source_ids {
        if let Some(rev) = library.store().source(&id)? {
            sources.push(SourceView::from(rev));
        }
    }
    Ok(sources)
}

fn push_file_entry(
    files: &mut Vec<KnowledgeExportFile>,
    total_bytes: &mut u64,
    path: String,
    bytes: u64,
    sha256: String,
) -> Result<()> {
    *total_bytes = total_bytes
        .checked_add(bytes)
        .ok_or(Error::InvalidInput("knowledge bundle size overflow"))?;
    if *total_bytes > MAX_EXPORT_TOTAL_BYTES || files.len() + 1 > MAX_EXPORT_FILES {
        return Err(Error::InvalidInput(
            "knowledge bundle exceeds export ceiling",
        ));
    }
    files.push(KnowledgeExportFile {
        path,
        bytes,
        sha256,
    });
    Ok(())
}

fn render_topic_frontmatter(
    out: &mut String,
    monitor_id: &str,
    monitor_name: &str,
    provenance: &KnowledgeProvenance,
) -> Result<()> {
    use std::fmt::Write as _;

    out.push_str("---\n");
    let _ = writeln!(out, "okf_version: {}", yaml_scalar(OKF_SPEC_VERSION)?);
    let _ = writeln!(out, "spec_commit: {}", yaml_scalar(OKF_SPEC_COMMIT)?);
    let _ = writeln!(out, "format: {}", yaml_scalar(KNOWLEDGE_EXPORT_FORMAT)?);
    let _ = writeln!(out, "topic_id: {}", yaml_scalar(monitor_id)?);
    let _ = writeln!(
        out,
        "title: {}",
        yaml_scalar(&sanitize_inline_text(monitor_name))?
    );
    let _ = writeln!(
        out,
        "projection_generation: {}",
        provenance.scope.projection_generation
    );
    let _ = writeln!(out, "cutoff_seq: {}", provenance.scope.cutoff_seq);
    let _ = writeln!(
        out,
        "log_epoch: {}",
        yaml_scalar(&provenance.scope.log_epoch)?
    );
    out.push_str("redacted: true\n");
    out.push_str("sources:\n");
    for src in &provenance.sources {
        let _ = writeln!(out, "  - id: {}", yaml_scalar(&src.revision_id)?);
        let _ = writeln!(
            out,
            "    name: {}",
            yaml_scalar(&sanitize_inline_text(&src.name))?
        );
        let _ = writeln!(
            out,
            "    origin: {}",
            yaml_scalar(&sanitize_inline_text(&src.origin))?
        );
    }
    out.push_str("---\n\n");
    Ok(())
}

fn render_topic_timeline(out: &mut String, provenance: &KnowledgeProvenance) {
    use std::fmt::Write as _;

    out.push_str("## Timeline\n\n");
    for item in &provenance.timeline {
        let src_label = item.source_revision.as_deref().unwrap_or("unknown");
        let rec_label = item.recording_id.as_deref().unwrap_or("none");
        let cap_ms = item
            .time
            .capture_start_ms
            .map_or_else(|| "unknown".to_owned(), |v| v.to_string());
        let _ = write!(
            out,
            "### {} ({})\n\n\
             - Source: `{}` | Recording: `{}` | State: `{}`\n\
             - Clocks: capture_ms={}, catalog_ms={}\n\
             - Provenance stale: transcript={}, translation={}\n",
            sanitize_inline_text(&item.item_id),
            sanitize_inline_text(&item.item_kind),
            sanitize_inline_text(src_label),
            sanitize_inline_text(rec_label),
            sanitize_inline_text(item.original_state.as_deref().unwrap_or("unknown")),
            cap_ms,
            item.time.catalog_committed_ms,
            item.stale_transcript,
            item.stale_translation,
        );
        if let Some(script) = &item.original_script {
            let _ = writeln!(out, "\n> Original: {}", sanitize_inline_text(script));
        }
        if let Some(tr) = &item.translated_text {
            let target = item.translation_target.as_deref().unwrap_or("en");
            let _ = writeln!(
                out,
                "> Translation ({}): {}",
                sanitize_inline_text(target),
                sanitize_inline_text(tr)
            );
        }
        out.push('\n');
    }
}

fn render_topic_markdown(
    monitor_id: &str,
    monitor_name: &str,
    provenance: &KnowledgeProvenance,
) -> Result<String> {
    use std::fmt::Write as _;

    let mut out = String::new();
    render_topic_frontmatter(&mut out, monitor_id, monitor_name, provenance)?;
    let _ = write!(
        out,
        "# Topic {}: {}\n\n\
         - Index: [index](../{INDEX_MD_FILE})\n\
         - Companion provenance: [provenance](../{PROVENANCE_FILE})\n\
         - Projection generation: {}\n\
         - Cutoff sequence: {} (epoch `{}`)\n\
         - Items: {}, edges: {}, truncated: {}\n\n",
        sanitize_inline_text(monitor_id),
        sanitize_inline_text(monitor_name),
        provenance.scope.projection_generation,
        provenance.scope.cutoff_seq,
        sanitize_inline_text(&provenance.scope.log_epoch),
        provenance.timeline.len(),
        provenance.edges.len(),
        provenance.scope.truncated,
    );
    render_topic_timeline(&mut out, provenance);
    out.push_str("## Relationships\n\n");
    for edge in &provenance.edges {
        let _ = writeln!(
            out,
            "- `{}` `{}` -> `{}` ({}; unresolved={})",
            edge.kind.as_str(),
            sanitize_inline_text(&edge.from_node),
            sanitize_inline_text(&edge.to_node),
            sanitize_inline_text(&edge.detail),
            edge.unresolved,
        );
    }
    Ok(out)
}

fn render_index_markdown(
    monitor_id: &str,
    topic_relpath: &str,
    provenance: &KnowledgeProvenance,
) -> Result<String> {
    use std::fmt::Write as _;

    let mut out = String::new();
    out.push_str("---\n");
    let _ = writeln!(out, "okf_version: {}", yaml_scalar(OKF_SPEC_VERSION)?);
    let _ = writeln!(out, "spec_commit: {}", yaml_scalar(OKF_SPEC_COMMIT)?);
    let _ = writeln!(out, "format: {}", yaml_scalar(KNOWLEDGE_EXPORT_FORMAT)?);
    let _ = writeln!(out, "topic_id: {}", yaml_scalar(monitor_id)?);
    let _ = writeln!(out, "cutoff_seq: {}", provenance.scope.cutoff_seq);
    out.push_str("redacted: true\n");
    out.push_str("---\n\n");
    let _ = write!(
        out,
        "# Sigy Knowledge Export ({})\n\n\
         - Topic page: [{}]({})\n\
         - Provenance manifest: [{}]({})\n\
         - Pinned OKF commit: `{}`\n\
         - Items: {}, edges: {}, sources: {}\n",
        sanitize_inline_text(monitor_id),
        sanitize_inline_text(monitor_id),
        topic_relpath,
        PROVENANCE_FILE,
        PROVENANCE_FILE,
        OKF_SPEC_COMMIT,
        provenance.timeline.len(),
        provenance.edges.len(),
        provenance.sources.len(),
    );
    Ok(out)
}

fn yaml_scalar(value: &str) -> Result<String> {
    serde_json::to_string(value).map_err(Into::into)
}

fn sanitize_inline_text(raw: &str) -> String {
    let clean: String = raw
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    clean
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace("```", "` ` `")
        .replace("~~~", "~ ~ ~")
        .replace("](", "] (")
}

fn validate_manifest_header(manifest: &KnowledgeExportManifest) -> Result<()> {
    if manifest.format != KNOWLEDGE_EXPORT_FORMAT
        || manifest.okf_spec_version != OKF_SPEC_VERSION
        || manifest.okf_spec_commit != OKF_SPEC_COMMIT
        || manifest.catalog
        || !manifest.redacted
        || manifest.authority != "none"
    {
        return Err(Error::InvalidInput("unsupported knowledge export manifest"));
    }
    validate_key(&manifest.scope.monitor_id, "monitor ID")?;
    if manifest.files.len() < 3 || manifest.files.len() > MAX_EXPORT_FILES {
        return Err(Error::InvalidInput("invalid knowledge manifest file count"));
    }
    Ok(())
}

fn validate_export_relpath(path: &str, monitor_id: &str) -> Result<()> {
    if path == INDEX_MD_FILE || path == PROVENANCE_FILE {
        return Ok(());
    }
    if path == format!("topics/{monitor_id}.md") {
        return Ok(());
    }
    Err(Error::InvalidInput("unexpected path in knowledge export"))
}

fn validate_markdown_page(
    content: &str,
    relpath: &str,
    manifest: &KnowledgeExportManifest,
    expected_files: &BTreeSet<String>,
) -> Result<()> {
    let Some(after_open) = content.strip_prefix("---\n") else {
        return Err(Error::InvalidInput("markdown missing YAML frontmatter"));
    };
    let Some(close_idx) = after_open.find("\n---") else {
        return Err(Error::InvalidInput("markdown frontmatter unterminated"));
    };
    if close_idx > MAX_YAML_FRONTMATTER_BYTES {
        return Err(Error::InvalidInput("markdown frontmatter exceeds limit"));
    }
    let frontmatter = &after_open[..close_idx];
    let body = &after_open[close_idx + 4..];

    let expected_ver = format!("okf_version: \"{OKF_SPEC_VERSION}\"");
    let expected_commit = format!("spec_commit: \"{OKF_SPEC_COMMIT}\"");
    let expected_topic = format!("topic_id: \"{}\"", manifest.scope.monitor_id);
    if !frontmatter.lines().any(|line| line.trim() == expected_ver)
        || !frontmatter
            .lines()
            .any(|line| line.trim() == expected_commit)
        || !frontmatter
            .lines()
            .any(|line| line.trim() == expected_topic)
        || !frontmatter
            .lines()
            .any(|line| line.trim() == "redacted: true")
    {
        return Err(Error::InvalidInput(
            "markdown frontmatter metadata mismatch",
        ));
    }
    if frontmatter.contains("!!") || frontmatter.contains("!<") {
        return Err(Error::InvalidInput("YAML tag directives are forbidden"));
    }

    let lower = content.to_ascii_lowercase();
    for forbidden in [
        "<script",
        "```bash",
        "```sh",
        "```powershell",
        "```python",
        "on_execute",
        "attestation_exec",
    ] {
        if lower.contains(forbidden) {
            return Err(Error::InvalidInput(
                "executable or script content forbidden in export",
            ));
        }
    }

    validate_markdown_links(body, relpath, expected_files)?;
    Ok(())
}

fn validate_markdown_links(
    body: &str,
    relpath: &str,
    expected_files: &BTreeSet<String>,
) -> Result<()> {
    let mut rest = body;
    while let Some(start) = rest.find("](") {
        let after = &rest[start + 2..];
        let Some(end) = after.find(')') else {
            return Err(Error::InvalidInput("unterminated markdown link"));
        };
        let target = after[..end].trim();
        if target.is_empty()
            || target.contains("://")
            || target.starts_with('/')
            || target.starts_with('\\')
        {
            return Err(Error::InvalidInput(
                "external or absolute markdown link forbidden",
            ));
        }
        let resolved = if relpath.starts_with("topics/") {
            target.strip_prefix("../").unwrap_or(target)
        } else {
            target
        };
        if resolved.contains("..") || !expected_files.contains(resolved) {
            return Err(Error::InvalidInput(
                "broken or escaping markdown link target",
            ));
        }
        rest = &after[end + 1..];
    }
    Ok(())
}

fn validate_provenance_alignment(
    manifest: &KnowledgeExportManifest,
    provenance: &KnowledgeProvenance,
) -> Result<()> {
    if provenance.format != KNOWLEDGE_EXPORT_FORMAT
        || provenance.okf_spec_version != OKF_SPEC_VERSION
        || provenance.okf_spec_commit != OKF_SPEC_COMMIT
        || !provenance.redacted
        || provenance.scope != manifest.scope
    {
        return Err(Error::InvalidInput("knowledge provenance scope mismatch"));
    }
    Ok(())
}

fn inventory_export_files(root: &Path) -> Result<BTreeSet<String>> {
    let mut found = BTreeSet::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        crate::library::reject_symlink(&path)?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| Error::InvalidInput("non-UTF-8 entry in knowledge export"))?;
        if name == MANIFEST_FILE {
            continue;
        }
        let meta = fs::symlink_metadata(&path)?;
        if name == "topics" && meta.is_dir() {
            for child in fs::read_dir(&path)? {
                let child = child?;
                let cpath = child.path();
                crate::library::reject_link(&cpath)?;
                if !fs::symlink_metadata(&cpath)?.is_file() {
                    return Err(Error::InvalidInput("unexpected non-file in topics dir"));
                }
                let cname = child
                    .file_name()
                    .into_string()
                    .map_err(|_| Error::InvalidInput("non-UTF-8 topic file"))?;
                found.insert(format!("topics/{cname}"));
            }
        } else if meta.is_file() {
            found.insert(name);
        } else {
            return Err(Error::InvalidInput(
                "unexpected directory in knowledge export",
            ));
        }
    }
    Ok(found)
}

fn ensure_fresh_destination(destination: &Path) -> Result<()> {
    if destination.try_exists()? || fs::symlink_metadata(destination).is_ok() {
        return Err(Error::InvalidInput(
            "knowledge export destination already exists",
        ));
    }
    let Some(parent) = destination.parent() else {
        return Err(Error::InvalidInput("invalid knowledge export destination"));
    };
    crate::library::reject_symlink(parent)?;
    Ok(())
}

fn make_staging_dir(destination: &Path, created_ms: i64) -> Result<PathBuf> {
    let parent = destination
        .parent()
        .ok_or(Error::InvalidInput("invalid knowledge export destination"))?;
    let name = destination
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or(Error::InvalidInput(
            "invalid knowledge export directory name",
        ))?;
    let stage = parent.join(format!(
        ".sigy-okf-stage-{name}-{}-{created_ms}",
        std::process::id()
    ));
    if stage.try_exists()? || fs::symlink_metadata(&stage).is_ok() {
        return Err(Error::InvalidInput("staging directory already exists"));
    }
    create_private_dir(&stage)?;
    Ok(stage)
}

fn create_private_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)?;
    Ok(())
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(u64, String)> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    let len = u64::try_from(bytes.len()).map_err(|_| Error::InvalidInput("file length"))?;
    Ok((len, sha256_hex(bytes)))
}

fn read_capped(path: &Path, max_bytes: u64) -> Result<Vec<u8>> {
    crate::library::reject_link(path)?;
    let mut bytes = Vec::new();
    File::open(path)?
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(Error::InvalidInput(
            "knowledge bundle file exceeds byte ceiling",
        ));
    }
    Ok(bytes)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}
