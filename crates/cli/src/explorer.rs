//! Self-contained, zero-CDN, XSS-safe HTML+SVG local trace explorer.
//!
//! Renders a single standalone HTML document displaying trace metadata, completeness and
//! clock-quality badges, explicit lower-bound/unknown warnings, an interactive SVG
//! DAG/waterfall chart with critical-path highlighting and slack bars, an operation
//! attribution table, and cryptographic evidence provenance.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use systemcircuit_analysis::{AttributionReport, NodeTiming, PathResult};
use systemcircuit_contracts::{
    ClockQuality, ComparisonNodeStatus, ComparisonReport, CompletenessStatus, ConfidenceClass,
    EdgeType, EvidenceClass, EvidenceRecord, GraphNode, GraphSnapshot, LatencyDistributionNs,
    NodeStatus, SimulationResult,
};
use systemcircuit_store::RunManifest;

/// Escapes all HTML-significant characters (`&`, `<`, `>`, `"`, `'`) so untrusted
/// telemetry or attribute strings can never inject HTML or executable `<script>` tags.
pub fn escape_html(input: &str) -> String {
    let mut escaped = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#x27;"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

/// Formats a nanosecond duration deterministically as `<ms>.<us3> ms` using pure integer math.
fn format_ms(ns: u64) -> String {
    let ms = ns / 1_000_000;
    let thousandths = (ns % 1_000_000) / 1_000;
    format!("{ms}.{thousandths:03} ms")
}

/// Formats a signed nanosecond delta deterministically as `[+|-]<ms>.<us3> ms`.
fn format_signed_ms(ns: i64) -> String {
    let abs = ns.unsigned_abs();
    let formatted = format_ms(abs);
    match ns.cmp(&0) {
        std::cmp::Ordering::Greater => format!("+{formatted}"),
        std::cmp::Ordering::Less => format!("-{formatted}"),
        std::cmp::Ordering::Equal => formatted,
    }
}

fn comparison_status_label(status: ComparisonNodeStatus) -> (&'static str, &'static str) {
    match status {
        ComparisonNodeStatus::Matched => ("matched", "badge-ok"),
        ComparisonNodeStatus::BaselineOnly => ("baseline_only", "badge-warn"),
        ComparisonNodeStatus::CandidateOnly => ("candidate_only", "badge-warn"),
        ComparisonNodeStatus::Unmatched => ("unmatched", "badge-danger"),
    }
}

fn format_dist_summary(dist: Option<&LatencyDistributionNs>) -> String {
    match dist {
        Some(d) => format!(
            "p50={} / p95={} (n={})",
            format_ms(d.p50_ns),
            format_ms(d.p95_ns),
            d.sample_count
        ),
        None => "n/a".to_owned(),
    }
}

/// Formats basis points (`0..=10_000`) as a deterministic percentage string (e.g. `70.00%`).
fn format_bps_pct(bps: u32) -> String {
    let whole = bps / 100;
    let frac = bps % 100;
    format!("{whole}.{frac:02}%")
}

fn completeness_label(status: CompletenessStatus) -> (&'static str, &'static str) {
    match status {
        CompletenessStatus::Complete => ("complete", "badge-ok"),
        CompletenessStatus::PartialMissingSpans => ("partial_missing_spans", "badge-warn"),
        CompletenessStatus::Sampled => ("sampled", "badge-warn"),
        CompletenessStatus::IncompleteUnknownGap => ("incomplete_unknown_gap", "badge-danger"),
    }
}

fn clock_quality_label(quality: ClockQuality) -> (&'static str, &'static str) {
    match quality {
        ClockQuality::MonotonicLocal => ("monotonic_local", "badge-ok"),
        ClockQuality::SynchronizedUtc => ("synchronized_utc", "badge-ok"),
        ClockQuality::UnsynchronizedSkewSuspected => {
            ("unsynchronized_skew_suspected", "badge-danger")
        }
        ClockQuality::Unknown => ("unknown", "badge-warn"),
    }
}

fn evidence_class_label(class: EvidenceClass) -> &'static str {
    match class {
        EvidenceClass::Observed => "OBSERVED",
        EvidenceClass::Derived => "DERIVED",
        EvidenceClass::Hypothesis => "HYPOTHESIS",
        EvidenceClass::Simulated => "SIMULATED",
        EvidenceClass::Experimental => "EXPERIMENTAL",
    }
}

fn confidence_label(confidence: ConfidenceClass) -> &'static str {
    match confidence {
        ConfidenceClass::Exact => "exact",
        ConfidenceClass::High => "high",
        ConfidenceClass::Medium => "medium",
        ConfidenceClass::Low => "low",
        ConfidenceClass::Unknown => "unknown",
    }
}

fn node_status_label(status: NodeStatus) -> &'static str {
    match status {
        NodeStatus::Ok => "ok",
        NodeStatus::Error => "error",
        NodeStatus::Unset => "unset",
        NodeStatus::Unknown => "unknown",
    }
}

fn edge_type_label(edge_type: EdgeType) -> &'static str {
    match edge_type {
        EdgeType::ParentOf => "parent_of",
        EdgeType::FollowsFrom => "follows_from",
        EdgeType::Awaits => "awaits",
        EdgeType::Message => "message",
        EdgeType::ResourceDependency => "resource_dependency",
        EdgeType::Inferred => "inferred",
    }
}

/// Scales `value` proportionally into `0..=pixel_span` using deterministic integer arithmetic.
fn scale_px(value: u64, total: u64, pixel_span: u64) -> u64 {
    if total == 0 || value == 0 {
        return 0;
    }
    let scaled = (u128::from(value) * u128::from(pixel_span)) / u128::from(total);
    u64::try_from(scaled).unwrap_or(pixel_span).min(pixel_span)
}

/// Truncates a string to at most `max_chars` characters for compact SVG label display.
fn truncate_chars(input: &str, max_chars: usize) -> String {
    let mut chars = input.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}...")
    } else {
        collected
    }
}

/// Renders a standalone, zero-CDN, XSS-safe HTML+SVG local explorer document for a trace.
pub fn render_html(
    manifest: &RunManifest,
    graph: &GraphSnapshot,
    path: &PathResult,
    attribution: &AttributionReport,
) -> String {
    render_html_with_overlays(manifest, graph, path, attribution, None, None)
}

/// Renders a standalone, zero-CDN, XSS-safe HTML+SVG local explorer document for a trace,
/// optionally embedding a fixed-DAG [`SimulationResult`] what-if panel (with mandatory
/// `SIMULATED` caveats and assumptions) and/or a side-by-side [`ComparisonReport`] panel.
pub fn render_html_with_overlays(
    manifest: &RunManifest,
    graph: &GraphSnapshot,
    path: &PathResult,
    attribution: &AttributionReport,
    simulation: Option<&SimulationResult>,
    comparison: Option<&ComparisonReport>,
) -> String {
    let mut out = String::with_capacity(16 * 1024);

    let title = format!(
        "SystemCircuit Explorer - {} / {}",
        graph.run_id, graph.trace_id
    );
    let _ = writeln!(
        out,
        "<!DOCTYPE html>\n\
         <html lang=\"en\">\n\
         <head>\n\
         <meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline';\">\n\
         <title>{}</title>\n\
         <style>{}</style>\n\
         </head>\n\
         <body>\n\
         <div class=\"container\">",
        escape_html(&title),
        STYLESHEET
    );

    render_header(&mut out, manifest, graph, path);
    render_lower_bound_banner(&mut out, path);
    if let Some(sim) = simulation {
        render_simulation_section(&mut out, sim);
    }
    if let Some(cmp) = comparison {
        render_comparison_section(&mut out, cmp);
    }
    render_kpi_cards(&mut out, graph, path);
    render_waterfall_section(&mut out, graph, path);
    render_attribution_section(&mut out, attribution);
    render_warnings_section(&mut out, path);
    render_evidence_section(&mut out, manifest, graph, path, attribution);

    let _ = writeln!(
        out,
        "</div>\n\
         <script>{INTERACTIVE_SCRIPT}</script>\n\
         </body>\n\
         </html>"
    );

    out
}

fn render_simulation_section(out: &mut String, sim: &SimulationResult) {
    let (comp_text, comp_cls) = completeness_label(sim.completeness);
    let switched_label = if sim.path_switched {
        "Yes (bottleneck shifted)"
    } else {
        "No (unchanged)"
    };

    let _ = writeln!(
        out,
        "<section class=\"panel panel-simulated\">\n\
           <div class=\"banner-simulated\" role=\"alert\">\n\
             <strong>SIMULATED \u{2014} Fixed-DAG Conditional Estimate (Not a Causal Guarantee)</strong>\n\
             <div class=\"muted\">Provenance: <code>{}</code> &bull; Request ID: <code>{}</code> &bull; Completeness: <span class=\"badge {comp_cls}\">{}</span></div>\n\
           </div>\n\
           <div class=\"kpi-grid\">\n\
             <div class=\"kpi-card\">\n\
               <div class=\"kpi-label\">Baseline Critical Path</div>\n\
               <div class=\"kpi-value\">{}</div>\n\
               <div class=\"kpi-sub\">{} ns</div>\n\
             </div>\n\
             <div class=\"kpi-card kpi-simulated\">\n\
               <div class=\"kpi-label\">Simulated Critical Path</div>\n\
               <div class=\"kpi-value\">{}</div>\n\
               <div class=\"kpi-sub\">{} ns</div>\n\
             </div>\n\
             <div class=\"kpi-card\">\n\
               <div class=\"kpi-label\">Predicted Savings</div>\n\
               <div class=\"kpi-value\">{}</div>\n\
               <div class=\"kpi-sub\">{} ns</div>\n\
             </div>\n\
             <div class=\"kpi-card\">\n\
               <div class=\"kpi-label\">Path Switched</div>\n\
               <div class=\"kpi-value\">{}</div>\n\
               <div class=\"kpi-sub\">Baseline: <code>{}</code> &rarr; Simulated: <code>{}</code></div>\n\
             </div>\n\
           </div>",
        escape_html(evidence_class_label(sim.provenance)),
        escape_html(&sim.request_id),
        escape_html(comp_text),
        format_ms(sim.baseline_critical_path_ns),
        sim.baseline_critical_path_ns,
        format_ms(sim.simulated_critical_path_ns),
        sim.simulated_critical_path_ns,
        format_signed_ms(sim.predicted_savings_ns),
        sim.predicted_savings_ns,
        escape_html(switched_label),
        escape_html(&sim.baseline_critical_nodes.join(" -> ")),
        escape_html(&sim.simulated_critical_nodes.join(" -> ")),
    );

    let _ = writeln!(out, "<h3>Fixed-DAG Modeling Assumptions</h3>");
    if sim.assumptions.is_empty() {
        let _ = writeln!(out, "<p class=\"muted\">No assumptions recorded.</p>");
    } else {
        let _ = writeln!(out, "<ul class=\"assumptions-list\">");
        for assumption in &sim.assumptions {
            let _ = writeln!(out, "<li>{}</li>", escape_html(assumption));
        }
        let _ = writeln!(out, "</ul>");
    }

    if !sim.warnings.is_empty() {
        let _ = writeln!(
            out,
            "<h3>Simulation Warnings ({})</h3>\n<ul class=\"warning-list\">",
            sim.warnings.len()
        );
        for w in &sim.warnings {
            let nodes_str = if w.node_ids.is_empty() {
                "none".to_owned()
            } else {
                w.node_ids.join(", ")
            };
            let _ = writeln!(
                out,
                "<li class=\"warning-item\">\n\
                   <span class=\"badge badge-danger\">{}</span>\n\
                   <span class=\"warning-msg\">{}</span>\n\
                   <div class=\"muted\">Affected nodes: <code>{}</code></div>\n\
                 </li>",
                escape_html(&w.code),
                escape_html(&w.message),
                escape_html(&nodes_str),
            );
        }
        let _ = writeln!(out, "</ul>");
    }

    let _ = writeln!(out, "</section>");
}

fn render_comparison_section(out: &mut String, cmp: &ComparisonReport) {
    let (comp_text, comp_cls) = completeness_label(cmp.completeness);

    let _ = writeln!(
        out,
        "<section class=\"panel\">\n\
           <div class=\"panel-head\">\n\
             <h2>Baseline vs Candidate Comparison</h2>\n\
             <div class=\"badges\">\n\
               <span class=\"badge badge-ok\">provenance: {}</span>\n\
               <span class=\"badge {comp_cls}\">completeness: {}</span>\n\
             </div>\n\
           </div>\n\
           <div class=\"meta-grid\">\n\
             <span><strong>Report:</strong> <code>{}</code></span>\n\
             <span><strong>Baseline:</strong> <code>{}</code> (<code>{}</code>)</span>\n\
             <span><strong>Candidate:</strong> <code>{}</code> (<code>{}</code>)</span>\n\
             <span><strong>Workload:</strong> <code>{}</code></span>\n\
             <span><strong>Scenario:</strong> <code>{}</code></span>\n\
           </div>\n\
           <div class=\"meta-grid\" style=\"margin-top:8px;\">\n\
             <span><strong>Matched Success (Base vs Cand):</strong> <code>{}</code> vs <code>{}</code></span>\n\
             <span><strong>All Outcomes (Base vs Cand):</strong> <code>{}</code> vs <code>{}</code></span>\n\
           </div>",
        escape_html(evidence_class_label(cmp.provenance)),
        escape_html(comp_text),
        escape_html(&cmp.report_id),
        escape_html(&cmp.baseline_run_id),
        escape_html(&cmp.baseline_revision),
        escape_html(&cmp.candidate_run_id),
        escape_html(&cmp.candidate_revision),
        escape_html(&cmp.workload_id),
        escape_html(&cmp.scenario_id),
        escape_html(&format_dist_summary(cmp.matched_success_baseline.as_ref())),
        escape_html(&format_dist_summary(cmp.matched_success_candidate.as_ref())),
        escape_html(&format_dist_summary(cmp.all_outcomes_baseline.as_ref())),
        escape_html(&format_dist_summary(cmp.all_outcomes_candidate.as_ref())),
    );

    if !cmp.warnings.is_empty() {
        let _ = writeln!(
            out,
            "<h3>Comparison &amp; Outcome Stratification Warnings ({})</h3>\n<ul class=\"warning-list\">",
            cmp.warnings.len()
        );
        for w in &cmp.warnings {
            let nodes_str = if w.node_ids.is_empty() {
                "none".to_owned()
            } else {
                w.node_ids.join(", ")
            };
            let _ = writeln!(
                out,
                "<li class=\"warning-item\">\n\
                   <span class=\"badge badge-danger\">{}</span>\n\
                   <span class=\"warning-msg\">{}</span>\n\
                   <div class=\"muted\">Affected operations/nodes: <code>{}</code></div>\n\
                 </li>",
                escape_html(&w.code),
                escape_html(&w.message),
                escape_html(&nodes_str),
            );
        }
        let _ = writeln!(out, "</ul>");
    }

    if !cmp.unmatched_baseline_operations.is_empty()
        || !cmp.unmatched_candidate_operations.is_empty()
    {
        let _ = writeln!(
            out,
            "<div class=\"meta-grid\" style=\"margin-top:10px;\">\n\
               <span><strong>Unmatched Baseline Ops:</strong> <code>{}</code></span>\n\
               <span><strong>Unmatched Candidate Ops:</strong> <code>{}</code></span>\n\
             </div>",
            escape_html(&if cmp.unmatched_baseline_operations.is_empty() {
                "none".to_owned()
            } else {
                cmp.unmatched_baseline_operations.join(", ")
            }),
            escape_html(&if cmp.unmatched_candidate_operations.is_empty() {
                "none".to_owned()
            } else {
                cmp.unmatched_candidate_operations.join(", ")
            }),
        );
    }

    render_comparison_table(out, cmp);
    let _ = writeln!(out, "</section>");
}

fn render_comparison_table(out: &mut String, cmp: &ComparisonReport) {
    let _ = writeln!(
        out,
        "<h3>Side-by-Side Operation Comparison</h3>\n\
         <div class=\"table-wrap\">\n\
         <table>\n\
           <thead>\n\
             <tr>\n\
               <th>Operation</th>\n\
               <th>Status</th>\n\
               <th>Confidence</th>\n\
               <th>Baseline (Excl)</th>\n\
               <th>Candidate (Excl)</th>\n\
               <th>Delta p50</th>\n\
               <th>Delta p95</th>\n\
             </tr>\n\
           </thead>\n\
           <tbody>"
    );

    for op in &cmp.operation_comparisons {
        let (status_text, status_cls) = comparison_status_label(op.status);
        let delta_p50_text = op
            .delta_p50_ns
            .map_or_else(|| "n/a".to_owned(), format_signed_ms);
        let delta_p95_text = op
            .delta_p95_ns
            .map_or_else(|| "n/a".to_owned(), format_signed_ms);
        let _ = writeln!(
            out,
            "<tr>\n\
               <td><code>{}</code></td>\n\
               <td><span class=\"badge {status_cls}\">{}</span></td>\n\
               <td><code>{}</code></td>\n\
               <td>{}</td>\n\
               <td>{}</td>\n\
               <td><code>{}</code></td>\n\
               <td><code>{}</code></td>\n\
             </tr>",
            escape_html(&op.canonical_operation_id),
            escape_html(status_text),
            escape_html(confidence_label(op.confidence)),
            escape_html(&format_dist_summary(op.baseline_exclusive_ns.as_ref())),
            escape_html(&format_dist_summary(op.candidate_exclusive_ns.as_ref())),
            escape_html(&delta_p50_text),
            escape_html(&delta_p95_text),
        );
    }

    let _ = writeln!(
        out,
        "  </tbody>\n\
         </table>\n\
         </div>"
    );
}

fn render_header(
    out: &mut String,
    manifest: &RunManifest,
    graph: &GraphSnapshot,
    path: &PathResult,
) {
    let (comp_text, comp_cls) = completeness_label(path.completeness);
    let (clock_text, clock_cls) = clock_quality_label(path.clock_quality);

    let _ = writeln!(
        out,
        "<header class=\"header\">\n\
         <div>\n\
           <h1>SystemCircuit Trace Explorer</h1>\n\
           <div class=\"meta-grid\">\n\
             <span><strong>Run:</strong> <code>{}</code></span>\n\
             <span><strong>Trace:</strong> <code>{}</code></span>\n\
             <span><strong>Revision:</strong> <code>{}</code></span>\n\
             <span><strong>Workload:</strong> <code>{}</code></span>\n\
             <span><strong>Sampling:</strong> <code>{}</code></span>\n\
             <span><strong>Schema:</strong> <code>{}</code></span>\n\
             <span><strong>Created:</strong> <code>{}</code></span>\n\
           </div>\n\
         </div>\n\
         <div class=\"badges\">\n\
           <span class=\"badge {comp_cls}\">completeness: {}</span>\n\
           <span class=\"badge {clock_cls}\">clock: {}</span>\n\
         </div>\n\
         </header>",
        escape_html(&graph.run_id),
        escape_html(&graph.trace_id),
        escape_html(&graph.source_revision),
        escape_html(&graph.workload_id),
        escape_html(&graph.sampling_policy),
        escape_html(&graph.schema_version),
        escape_html(&manifest.created_at_utc),
        escape_html(comp_text),
        escape_html(clock_text),
    );
}

fn render_lower_bound_banner(out: &mut String, path: &PathResult) {
    if !path.is_lower_bound_only {
        return;
    }

    let (comp_text, _) = completeness_label(path.completeness);
    let (clock_text, _) = clock_quality_label(path.clock_quality);
    let _ = writeln!(
        out,
        "<section class=\"banner-warning\" role=\"alert\">\n\
           <strong>LOWER-BOUND ONLY WARNING:</strong> \
           Critical-path duration ({} / {} ns) is a <em>lower bound only</em>. \
           Completeness is <code>{}</code>, clock quality is <code>{}</code>, \
           and unexplained wall-clock gap is <code>{}</code> ({} ns). \
           Do not treat missing intervals or unsynchronized clocks as zero latency.\n\
         </section>",
        format_ms(path.critical_path_duration_ns),
        path.critical_path_duration_ns,
        escape_html(comp_text),
        escape_html(clock_text),
        format_ms(path.unexplained_gap_ns),
        path.unexplained_gap_ns,
    );
}

fn render_kpi_cards(out: &mut String, graph: &GraphSnapshot, path: &PathResult) {
    let tie_label = if path.has_critical_path_ties {
        "Yes (multiple equal paths)"
    } else {
        "No (unique)"
    };
    let lower_bound_label = if path.is_lower_bound_only {
        "Yes (caveated)"
    } else {
        "No (complete)"
    };

    let _ = writeln!(
        out,
        "<section class=\"kpi-grid\">\n\
           <div class=\"kpi-card kpi-critical\">\n\
             <div class=\"kpi-label\">Critical Path Duration</div>\n\
             <div class=\"kpi-value\">{}</div>\n\
             <div class=\"kpi-sub\">{} ns ({} CP nodes)</div>\n\
           </div>\n\
           <div class=\"kpi-card\">\n\
             <div class=\"kpi-label\">Observed Wall Duration</div>\n\
             <div class=\"kpi-value\">{}</div>\n\
             <div class=\"kpi-sub\">{} ns</div>\n\
           </div>\n\
           <div class=\"kpi-card\">\n\
             <div class=\"kpi-label\">Unexplained Gap</div>\n\
             <div class=\"kpi-value\">{}</div>\n\
             <div class=\"kpi-sub\">{} ns</div>\n\
           </div>\n\
           <div class=\"kpi-card\">\n\
             <div class=\"kpi-label\">Graph Size &amp; Ties</div>\n\
             <div class=\"kpi-value\">{} nodes / {} edges</div>\n\
             <div class=\"kpi-sub\">Ties: {} &bull; Lower-bound: {}</div>\n\
           </div>\n\
         </section>",
        format_ms(path.critical_path_duration_ns),
        path.critical_path_duration_ns,
        path.critical_path_node_ids.len(),
        format_ms(path.observed_wall_duration_ns),
        path.observed_wall_duration_ns,
        format_ms(path.unexplained_gap_ns),
        path.unexplained_gap_ns,
        graph.nodes.len(),
        graph.edges.len(),
        escape_html(tie_label),
        escape_html(lower_bound_label),
    );
}

#[derive(Clone, Copy)]
struct WaterfallLayout {
    row_height: u64,
    header_height: u64,
    left_col: u64,
    timeline_w: u64,
    total_w: u64,
    total_h: u64,
    max_schedule_ns: u64,
}

fn build_ordered_nodes<'a>(graph: &'a GraphSnapshot, path: &PathResult) -> Vec<&'a GraphNode> {
    let mut ordered_nodes: Vec<&GraphNode> = graph.nodes.iter().collect();
    ordered_nodes.sort_by(|a, b| {
        let a_es = path
            .node_timings
            .get(&a.id)
            .map_or(u64::MAX, |t| t.earliest_start_ns);
        let b_es = path
            .node_timings
            .get(&b.id)
            .map_or(u64::MAX, |t| t.earliest_start_ns);
        (a_es, a.start_utc_ns, &a.id).cmp(&(b_es, b.start_utc_ns, &b.id))
    });
    ordered_nodes
}

fn compute_waterfall_layout(node_count: usize, path: &PathResult) -> WaterfallLayout {
    let max_schedule_ns = path
        .node_timings
        .values()
        .map(|t| t.latest_finish_ns.max(t.earliest_finish_ns))
        .max()
        .unwrap_or(0)
        .max(path.critical_path_duration_ns)
        .max(path.observed_wall_duration_ns)
        .max(1);

    let row_height = 38;
    let header_height = 34;
    let left_col = 240;
    let timeline_w = 560;
    let right_col = 220;
    let total_w = left_col + timeline_w + right_col;
    let count_u64 = u64::try_from(node_count).unwrap_or(0);
    let total_h = header_height + count_u64 * row_height + 20;

    WaterfallLayout {
        row_height,
        header_height,
        left_col,
        timeline_w,
        total_w,
        total_h,
        max_schedule_ns,
    }
}

fn render_waterfall_section(out: &mut String, graph: &GraphSnapshot, path: &PathResult) {
    let ordered_nodes = build_ordered_nodes(graph, path);
    let cp_set: BTreeSet<&str> = path
        .critical_path_node_ids
        .iter()
        .map(String::as_str)
        .collect();
    let layout = compute_waterfall_layout(ordered_nodes.len(), path);

    let mut row_index: BTreeMap<&str, u64> = BTreeMap::new();
    for (idx, node) in ordered_nodes.iter().enumerate() {
        row_index.insert(node.id.as_str(), u64::try_from(idx).unwrap_or(0));
    }

    let _ = writeln!(
        out,
        "<section class=\"panel\">\n\
           <div class=\"panel-head\">\n\
             <h2>Execution DAG &amp; Critical-Path Waterfall</h2>\n\
             <div class=\"legend\">\n\
               <span class=\"legend-item\"><i class=\"swatch swatch-cp\"></i>Critical (exclusive)</span>\n\
               <span class=\"legend-item\"><i class=\"swatch swatch-noncp\"></i>Non-critical (exclusive)</span>\n\
               <span class=\"legend-item\"><i class=\"swatch swatch-incl\"></i>Inclusive span</span>\n\
               <span class=\"legend-item\"><i class=\"swatch swatch-slack\"></i>Slack window</span>\n\
             </div>\n\
           </div>\n\
           <div class=\"svg-wrap\">\n\
           <svg viewBox=\"0 0 {} {}\" width=\"100%\" role=\"img\" aria-label=\"Execution DAG waterfall\">\n\
           <rect x=\"0\" y=\"0\" width=\"{}\" height=\"{}\" fill=\"#0f172a\" rx=\"6\"/>",
        layout.total_w, layout.total_h, layout.total_w, layout.total_h,
    );

    render_svg_grid(out, layout);
    render_svg_edges(out, graph, path, &row_index, &cp_set, layout);

    for (idx, node) in ordered_nodes.iter().enumerate() {
        let idx_u64 = u64::try_from(idx).unwrap_or(0);
        let y = layout.header_height + idx_u64 * layout.row_height;
        let timing = path.node_timings.get(&node.id);
        let is_on_cp = cp_set.contains(node.id.as_str());
        render_svg_node_row(out, node, timing, is_on_cp, y, layout);
    }

    let _ = writeln!(
        out,
        "</svg>\n\
         </div>\n\
         <div class=\"inspector\" id=\"node-inspector\">\n\
           <div class=\"inspector-title\">Node Inspector <span class=\"muted\">(click any bar above to inspect attributes &amp; timings)</span></div>\n\
           <div class=\"inspector-body\" id=\"inspector-body\">No node selected.</div>\n\
         </div>\n\
         </section>"
    );
}

fn render_svg_grid(out: &mut String, layout: WaterfallLayout) {
    for step in 0_u64..=4 {
        let x = layout.left_col + (layout.timeline_w * step) / 4;
        let tick_ns = (layout.max_schedule_ns * step) / 4;
        let _ = writeln!(
            out,
            "<line x1=\"{x}\" y1=\"{}\" x2=\"{x}\" y2=\"{}\" stroke=\"#1e293b\" stroke-width=\"1\"/>\n\
             <text x=\"{x}\" y=\"22\" fill=\"#94a3b8\" font-size=\"11\" text-anchor=\"middle\" font-family=\"monospace\">{}</text>",
            layout.header_height,
            layout.total_h.saturating_sub(10),
            escape_html(&format_ms(tick_ns)),
        );
    }
    let _ = writeln!(
        out,
        "<text x=\"12\" y=\"22\" fill=\"#cbd5e1\" font-size=\"11\" font-weight=\"bold\" font-family=\"monospace\">Operation / Node</text>\n\
         <text x=\"{}\" y=\"22\" fill=\"#cbd5e1\" font-size=\"11\" font-weight=\"bold\" font-family=\"monospace\">Excl / Incl / Slack</text>",
        layout.left_col + layout.timeline_w + 12,
    );
}

fn render_svg_edges(
    out: &mut String,
    graph: &GraphSnapshot,
    path: &PathResult,
    row_index: &BTreeMap<&str, u64>,
    cp_set: &BTreeSet<&str>,
    layout: WaterfallLayout,
) {
    for edge in &graph.edges {
        let (Some(&src_row), Some(&dst_row)) = (
            row_index.get(edge.source.as_str()),
            row_index.get(edge.target.as_str()),
        ) else {
            continue;
        };
        let (Some(src_t), Some(dst_t)) = (
            path.node_timings.get(&edge.source),
            path.node_timings.get(&edge.target),
        ) else {
            continue;
        };

        let x1 = layout.left_col
            + scale_px(
                src_t.earliest_finish_ns,
                layout.max_schedule_ns,
                layout.timeline_w,
            );
        let y1 = layout.header_height + src_row * layout.row_height + layout.row_height / 2;
        let x2 = layout.left_col
            + scale_px(
                dst_t.earliest_start_ns,
                layout.max_schedule_ns,
                layout.timeline_w,
            );
        let y2 = layout.header_height + dst_row * layout.row_height + layout.row_height / 2;

        let blocking = systemcircuit_analysis::is_blocking_edge(edge.edge_type);
        let is_cp_edge = blocking
            && cp_set.contains(edge.source.as_str())
            && cp_set.contains(edge.target.as_str());
        let stroke = if is_cp_edge {
            "#f43f5e"
        } else if blocking {
            "#475569"
        } else {
            "#334155"
        };
        let dash = if blocking {
            ""
        } else {
            " stroke-dasharray=\"3,3\""
        };
        let title_text = format!(
            "{} -> {} ({}, confidence: {})",
            edge.source,
            edge.target,
            edge_type_label(edge.edge_type),
            confidence_label(edge.confidence)
        );
        let mid_x = x1.min(x2) + (x1.abs_diff(x2) / 2);
        let _ = writeln!(
            out,
            "<path d=\"M {x1} {y1} C {mid_x} {y1}, {mid_x} {y2}, {x2} {y2}\" \
             fill=\"none\" stroke=\"{stroke}\" stroke-width=\"1.4\" opacity=\"0.75\"{dash}>\
             <title>{}</title></path>",
            escape_html(&title_text)
        );
    }
}

fn format_node_attributes(node: &GraphNode) -> String {
    if node.attributes.is_empty() {
        "none".to_owned()
    } else {
        node.attributes
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ")
    }
}

fn render_svg_node_row(
    out: &mut String,
    node: &GraphNode,
    timing: Option<&NodeTiming>,
    is_on_cp: bool,
    y: u64,
    layout: WaterfallLayout,
) {
    let exclusive_ns = timing.map_or_else(
        || node.exclusive_duration_ns.unwrap_or(node.duration_ns),
        |t| t.exclusive_duration_ns,
    );
    let earliest_start_ns = timing.map_or(0, |t| t.earliest_start_ns);
    let earliest_finish_ns = timing.map_or(exclusive_ns, |t| t.earliest_finish_ns);
    let latest_finish_ns = timing.map_or(earliest_finish_ns, |t| t.latest_finish_ns);
    let slack_ns = timing.map_or(0, |t| t.slack_ns);

    let bar_x =
        layout.left_col + scale_px(earliest_start_ns, layout.max_schedule_ns, layout.timeline_w);
    let excl_w = scale_px(exclusive_ns, layout.max_schedule_ns, layout.timeline_w).max(3);
    let incl_w = scale_px(node.duration_ns, layout.max_schedule_ns, layout.timeline_w).max(excl_w);
    let slack_w = if slack_ns > 0 {
        scale_px(slack_ns, layout.max_schedule_ns, layout.timeline_w).max(2)
    } else {
        0
    };

    let display_name = node
        .canonical_operation_id
        .as_deref()
        .unwrap_or(node.id.as_str());
    let short_label = truncate_chars(&format!("{display_name} ({})", node.service), 30);
    let (fill_color, incl_fill, row_bg) = if is_on_cp {
        ("#e11d48", "rgba(225,29,72,0.22)", "#1e1b2e")
    } else {
        ("#3b82f6", "rgba(59,130,246,0.22)", "#131c31")
    };
    let metrics_text = format!(
        "{} / {} / +{}",
        format_ms(exclusive_ns),
        format_ms(node.duration_ns),
        format_ms(slack_ns)
    );
    let tooltip = format!(
        "{} [{}] service={} kind={} status={} excl={}ns incl={}ns slack={}ns critical={}",
        node.id,
        display_name,
        node.service,
        node.kind,
        node_status_label(node.status),
        exclusive_ns,
        node.duration_ns,
        slack_ns,
        is_on_cp
    );

    let _ = writeln!(
        out,
        "<g class=\"node-row\" tabindex=\"0\" role=\"button\" \
         data-node-id=\"{}\" data-operation=\"{}\" data-service=\"{}\" data-kind=\"{}\" \
         data-status=\"{}\" data-host=\"{}\" data-duration-ns=\"{}\" data-exclusive-ns=\"{}\" \
         data-es-ns=\"{earliest_start_ns}\" data-ef-ns=\"{earliest_finish_ns}\" \
         data-lf-ns=\"{latest_finish_ns}\" data-slack-ns=\"{slack_ns}\" \
         data-critical=\"{is_on_cp}\" data-attrs=\"{}\">\n\
         <title>{}</title>\n\
         <rect x=\"4\" y=\"{}\" width=\"{}\" height=\"{}\" fill=\"{row_bg}\" rx=\"4\"/>\n\
         <text x=\"12\" y=\"{}\" fill=\"#e2e8f0\" font-size=\"11\" font-family=\"monospace\">{}</text>\n\
         <rect x=\"{bar_x}\" y=\"{}\" width=\"{incl_w}\" height=\"18\" fill=\"{incl_fill}\" stroke=\"{fill_color}\" stroke-width=\"1\" rx=\"3\"/>\n\
         <rect x=\"{bar_x}\" y=\"{}\" width=\"{excl_w}\" height=\"18\" fill=\"{fill_color}\" rx=\"3\"/>",
        escape_html(&node.id),
        escape_html(display_name),
        escape_html(&node.service),
        escape_html(&node.kind),
        escape_html(node_status_label(node.status)),
        escape_html(node.host.as_deref().unwrap_or("unknown")),
        node.duration_ns,
        exclusive_ns,
        escape_html(&format_node_attributes(node)),
        escape_html(&tooltip),
        y + 3,
        layout.total_w.saturating_sub(8),
        layout.row_height.saturating_sub(6),
        y + 23,
        escape_html(&short_label),
        y + 10,
        y + 10,
    );

    if slack_w > 0 {
        let _ = writeln!(
            out,
            "<rect x=\"{}\" y=\"{}\" width=\"{slack_w}\" height=\"8\" fill=\"#14b8a6\" fill-opacity=\"0.35\" stroke=\"#14b8a6\" stroke-dasharray=\"3,2\" rx=\"2\"/>",
            bar_x + excl_w,
            y + 15,
        );
    }

    let _ = writeln!(
        out,
        "<text x=\"{}\" y=\"{}\" fill=\"#cbd5e1\" font-size=\"10\" font-family=\"monospace\">{}</text>\n\
         </g>",
        layout.left_col + layout.timeline_w + 12,
        y + 23,
        escape_html(&metrics_text),
    );
}

fn render_attribution_section(out: &mut String, attribution: &AttributionReport) {
    let _ = writeln!(
        out,
        "<section class=\"panel\">\n\
           <h2>Operation Attribution (Zero Double-Counting)</h2>\n\
           <div class=\"table-wrap\">\n\
           <table>\n\
             <thead>\n\
               <tr>\n\
                 <th>Operation</th>\n\
                 <th>Nodes</th>\n\
                 <th>Inclusive</th>\n\
                 <th>Exclusive</th>\n\
                 <th>Critical Excl.</th>\n\
                 <th>Non-Critical Excl.</th>\n\
                 <th>Critical Share</th>\n\
               </tr>\n\
             </thead>\n\
             <tbody>"
    );

    for op in &attribution.operations {
        let _ = writeln!(
            out,
            "<tr>\n\
               <td><code>{}</code></td>\n\
               <td>{}</td>\n\
               <td>{} <span class=\"muted\">({} ns)</span></td>\n\
               <td>{} <span class=\"muted\">({} ns)</span></td>\n\
               <td><strong>{}</strong> <span class=\"muted\">({} ns)</span></td>\n\
               <td>{} <span class=\"muted\">({} ns)</span></td>\n\
               <td>{} <span class=\"muted\">({} bps)</span></td>\n\
             </tr>",
            escape_html(&op.operation_id),
            op.node_count,
            format_ms(op.total_inclusive_ns),
            op.total_inclusive_ns,
            format_ms(op.total_exclusive_ns),
            op.total_exclusive_ns,
            format_ms(op.critical_path_exclusive_ns),
            op.critical_path_exclusive_ns,
            format_ms(op.noncritical_exclusive_ns),
            op.noncritical_exclusive_ns,
            format_bps_pct(op.critical_share_bps),
            op.critical_share_bps,
        );
    }

    let _ = writeln!(
        out,
        "    </tbody>\n\
           </table>\n\
           </div>\n\
         </section>"
    );
}

fn render_warnings_section(out: &mut String, path: &PathResult) {
    let _ = writeln!(
        out,
        "<section class=\"panel\">\n\
           <h2>Warnings &amp; Unknowns ({})</h2>",
        path.warnings.len()
    );

    if path.warnings.is_empty() {
        let _ = writeln!(
            out,
            "<p class=\"muted\">No graph or analysis warnings were emitted for this trace.</p>"
        );
    } else {
        let _ = writeln!(out, "<ul class=\"warning-list\">");
        for w in &path.warnings {
            let nodes_str = if w.node_ids.is_empty() {
                "none".to_owned()
            } else {
                w.node_ids.join(", ")
            };
            let _ = writeln!(
                out,
                "<li class=\"warning-item\">\n\
                   <span class=\"badge badge-danger\">{}</span>\n\
                   <span class=\"warning-msg\">{}</span>\n\
                   <div class=\"muted\">Affected nodes: <code>{}</code></div>\n\
                 </li>",
                escape_html(&w.code),
                escape_html(&w.message),
                escape_html(&nodes_str),
            );
        }
        let _ = writeln!(out, "</ul>");
    }

    let _ = writeln!(out, "</section>");
}

fn render_evidence_section(
    out: &mut String,
    manifest: &RunManifest,
    graph: &GraphSnapshot,
    path: &PathResult,
    attribution: &AttributionReport,
) {
    let _ = writeln!(
        out,
        "<section class=\"panel\">\n\
           <h2>Evidence &amp; Cryptographic Provenance</h2>\n\
           <div class=\"evidence-grid\">"
    );

    render_evidence_card(out, "Critical Path Evidence", &path.evidence);
    render_evidence_card(out, "Attribution Evidence", &attribution.evidence);

    let _ = writeln!(out, "</div>\n<h3>Run Manifest SHA-256 Digests</h3>\n<div class=\"table-wrap\"><table><thead><tr><th>Artifact Path</th><th>SHA-256</th></tr></thead><tbody>");
    for (rel_path, digest) in &manifest.artifacts {
        let _ = writeln!(
            out,
            "<tr><td><code>{}</code></td><td><code>{}</code></td></tr>",
            escape_html(rel_path),
            escape_html(digest),
        );
    }
    let _ = writeln!(out, "</tbody></table></div>");

    if !graph.artifact_hashes.is_empty() {
        let _ = writeln!(
            out,
            "<h3>Snapshot Artifact Hashes</h3>\n<div class=\"table-wrap\"><table><thead><tr><th>Artifact</th><th>SHA-256</th></tr></thead><tbody>"
        );
        for (name, digest) in &graph.artifact_hashes {
            let _ = writeln!(
                out,
                "<tr><td><code>{}</code></td><td><code>{}</code></td></tr>",
                escape_html(name),
                escape_html(digest),
            );
        }
        let _ = writeln!(out, "</tbody></table></div>");
    }

    let _ = writeln!(out, "</section>");
}

fn render_evidence_card(out: &mut String, heading: &str, record: &EvidenceRecord) {
    let _ = writeln!(
        out,
        "<div class=\"evidence-card\">\n\
           <h3>{}</h3>\n\
           <dl class=\"kv-list\">\n\
             <dt>Evidence ID</dt><dd><code>{}</code></dd>\n\
             <dt>Class / Confidence</dt><dd><code>{}</code> / <code>{}</code></dd>\n\
             <dt>Algorithm Version</dt><dd><code>{}</code></dd>\n\
             <dt>Source Ref</dt><dd><code>{}</code></dd>\n\
             <dt>Source Hash</dt><dd><code>{}:{}</code></dd>\n\
             <dt>Claim</dt><dd>{}</dd>\n\
           </dl>",
        escape_html(heading),
        escape_html(&record.evidence_id),
        escape_html(evidence_class_label(record.evidence_class)),
        escape_html(confidence_label(record.confidence)),
        escape_html(&record.algorithm_version),
        escape_html(&record.source_ref),
        escape_html(&record.source_hash.algorithm),
        escape_html(&record.source_hash.value),
        escape_html(&record.claim),
    );

    if !record.limitations.is_empty() {
        let _ = writeln!(
            out,
            "<div class=\"limitations\"><strong>Limitations:</strong><ul>"
        );
        for lim in &record.limitations {
            let _ = writeln!(out, "<li>{}</li>", escape_html(lim));
        }
        let _ = writeln!(out, "</ul></div>");
    }

    let _ = writeln!(out, "</div>");
}

const STYLESHEET: &str = r"
:root { color-scheme: dark; }
* { box-sizing: border-box; }
body { margin: 0; font-family: system-ui, -apple-system, Segoe UI, Roboto, sans-serif; background: #020617; color: #e2e8f0; line-height: 1.5; }
.container { max-width: 1180px; margin: 0 auto; padding: 20px; display: flex; flex-direction: column; gap: 18px; }
.header { display: flex; justify-content: space-between; align-items: flex-start; flex-wrap: wrap; gap: 12px; background: #0f172a; border: 1px solid #1e293b; border-radius: 8px; padding: 16px 20px; }
h1 { margin: 0 0 8px 0; font-size: 1.35rem; color: #f8fafc; }
h2 { margin: 0 0 12px 0; font-size: 1.05rem; color: #f1f5f9; }
h3 { margin: 12px 0 8px 0; font-size: 0.95rem; color: #cbd5e1; }
code { font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; font-size: 0.85em; color: #93c5fd; word-break: break-all; }
.meta-grid { display: flex; flex-wrap: wrap; gap: 10px 18px; font-size: 0.85rem; color: #cbd5e1; }
.badges { display: flex; gap: 8px; flex-wrap: wrap; }
.badge { display: inline-block; padding: 3px 9px; border-radius: 999px; font-size: 0.78rem; font-weight: 600; font-family: ui-monospace, monospace; }
.badge-ok { background: #064e3b; color: #6ee7b7; border: 1px solid #059669; }
.badge-warn { background: #451a03; color: #fcd34d; border: 1px solid #d97706; }
.badge-danger { background: #4c0519; color: #fda4af; border: 1px solid #e11d48; }
.banner-warning { background: #450a0a; border: 1px solid #ef4444; color: #fecaca; border-radius: 8px; padding: 14px 18px; font-size: 0.92rem; }
.panel-simulated { border-color: #d97706; }
.banner-simulated { background: #451a03; border: 1px solid #f59e0b; color: #fef3c7; border-radius: 6px; padding: 12px 16px; margin-bottom: 12px; font-size: 0.92rem; }
.kpi-simulated { border-color: #f59e0b; }
.assumptions-list { margin: 6px 0 12px 20px; padding: 0; font-size: 0.86rem; color: #cbd5e1; display: flex; flex-direction: column; gap: 6px; }
.kpi-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(220px, 1fr)); gap: 12px; }
.kpi-card { background: #0f172a; border: 1px solid #1e293b; border-radius: 8px; padding: 14px 16px; }
.kpi-critical { border-color: #e11d48; }
.kpi-label { font-size: 0.78rem; text-transform: uppercase; letter-spacing: 0.04em; color: #94a3b8; }
.kpi-value { font-size: 1.35rem; font-weight: 700; color: #f8fafc; margin-top: 4px; font-family: ui-monospace, monospace; }
.kpi-sub { font-size: 0.8rem; color: #94a3b8; margin-top: 4px; }
.panel { background: #0f172a; border: 1px solid #1e293b; border-radius: 8px; padding: 16px 20px; }
.panel-head { display: flex; justify-content: space-between; align-items: center; flex-wrap: wrap; gap: 8px; margin-bottom: 10px; }
.legend { display: flex; gap: 14px; flex-wrap: wrap; font-size: 0.8rem; color: #cbd5e1; }
.legend-item { display: inline-flex; align-items: center; gap: 6px; }
.swatch { display: inline-block; width: 12px; height: 12px; border-radius: 2px; }
.swatch-cp { background: #e11d48; }
.swatch-noncp { background: #3b82f6; }
.swatch-incl { background: rgba(59,130,246,0.22); border: 1px solid #3b82f6; }
.swatch-slack { background: rgba(20,184,166,0.35); border: 1px dashed #14b8a6; }
.svg-wrap { overflow-x: auto; }
.node-row { cursor: pointer; }
.node-row:hover rect:first-of-type { stroke: #94a3b8; stroke-width: 1; }
.inspector { margin-top: 12px; background: #020617; border: 1px solid #1e293b; border-radius: 6px; padding: 12px 14px; }
.inspector-title { font-weight: 600; font-size: 0.88rem; margin-bottom: 6px; color: #f1f5f9; }
.inspector-body { font-family: ui-monospace, monospace; font-size: 0.82rem; color: #cbd5e1; white-space: pre-wrap; word-break: break-word; }
.table-wrap { overflow-x: auto; }
table { width: 100%; border-collapse: collapse; font-size: 0.86rem; }
th, td { text-align: left; padding: 8px 10px; border-bottom: 1px solid #1e293b; }
th { color: #94a3b8; font-weight: 600; font-size: 0.78rem; text-transform: uppercase; }
.muted { color: #94a3b8; font-size: 0.82em; }
.warning-list { list-style: none; padding: 0; margin: 0; display: flex; flex-direction: column; gap: 10px; }
.warning-item { background: #1c1017; border: 1px solid #7f1d1d; border-radius: 6px; padding: 10px 12px; }
.warning-msg { margin-left: 8px; color: #fecdd3; }
.evidence-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(320px, 1fr)); gap: 14px; }
.evidence-card { background: #020617; border: 1px solid #1e293b; border-radius: 6px; padding: 12px 14px; }
.kv-list { display: grid; grid-template-columns: 140px 1fr; gap: 4px 10px; margin: 0; font-size: 0.84rem; }
.kv-list dt { color: #94a3b8; font-weight: 600; }
.kv-list dd { margin: 0; color: #e2e8f0; }
.limitations { margin-top: 10px; font-size: 0.82rem; color: #cbd5e1; }
.limitations ul { margin: 4px 0 0 18px; padding: 0; }
";

const INTERACTIVE_SCRIPT: &str = r"
(function () {
  var body = document.getElementById('inspector-body');
  if (!body) return;
  var rows = document.querySelectorAll('.node-row');
  function show(el) {
    var d = el.dataset;
    var lines = [
      'Node ID:       ' + (d.nodeId || ''),
      'Operation:     ' + (d.operation || ''),
      'Service:       ' + (d.service || ''),
      'Kind / Status: ' + (d.kind || '') + ' / ' + (d.status || ''),
      'Host:          ' + (d.host || ''),
      'Critical:      ' + (d.critical || ''),
      'Inclusive ns:  ' + (d.durationNs || '0'),
      'Exclusive ns:  ' + (d.exclusiveNs || '0'),
      'Schedule ns:   ES=' + (d.esNs || '0') + ' EF=' + (d.efNs || '0') + ' LF=' + (d.lfNs || '0') + ' Slack=' + (d.slackNs || '0'),
      'Attributes:    ' + (d.attrs || 'none')
    ];
    body.textContent = lines.join('\n');
  }
  for (var i = 0; i < rows.length; i++) {
    rows[i].addEventListener('click', function () { show(this); });
    rows[i].addEventListener('keydown', function (ev) {
      if (ev.key === 'Enter' || ev.key === ' ') { ev.preventDefault(); show(this); }
    });
  }
})();
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_html_neutralizes_all_special_chars() {
        let raw = r#"<script>alert("xss" & '1')</script>"#;
        let escaped = escape_html(raw);
        assert_eq!(
            escaped,
            "&lt;script&gt;alert(&quot;xss&quot; &amp; &#x27;1&#x27;)&lt;/script&gt;"
        );
        assert!(!escaped.contains("<script>"));
    }

    #[test]
    fn format_ms_uses_exact_integer_math() {
        assert_eq!(format_ms(0), "0.000 ms");
        assert_eq!(format_ms(100_000_000), "100.000 ms");
        assert_eq!(format_ms(12_345_678), "12.345 ms");
    }
}
