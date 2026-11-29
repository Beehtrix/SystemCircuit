#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;
use systemcircuit_contracts::{
    canonical_json_bytes, ComparisonReport, EvidenceRecord, ExperimentManifest, GraphSnapshot,
    SimulationRequest,
};

fuzz_target!(|data: &[u8]| {
    if let Ok(snapshot) = serde_json::from_slice::<GraphSnapshot>(data) {
        let _ = snapshot.validate();
        let _ = canonical_json_bytes(&snapshot);
    }

    if let Ok(report) = serde_json::from_slice::<ComparisonReport>(data) {
        let _ = report.validate();
        let _ = canonical_json_bytes(&report);
    }

    if let Ok(manifest) = serde_json::from_slice::<ExperimentManifest>(data) {
        let _ = manifest.validate();
        let _ = canonical_json_bytes(&manifest);
    }

    if let Ok(evidence) = serde_json::from_slice::<EvidenceRecord>(data) {
        let _ = evidence.validate();
        let _ = canonical_json_bytes(&evidence);
    }

    if let Ok(sim_req) = serde_json::from_slice::<SimulationRequest>(data) {
        let _ = sim_req.validate();
        let _ = canonical_json_bytes(&sim_req);
    }
});
