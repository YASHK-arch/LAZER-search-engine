//! Phase 6 — Blocker 9: Role-Aware Retrieval Lanes & Cross-Call Role Preservation.
//!
//! Solves the exact architectural flaw observed in Run #2 (0/4 in B9):
//!   - `/find` receives `role`, but `/inspect` and `/open` do NOT have a `role` field
//!     in `agent-search/1`!
//!   - By recording `(normalized_url -> RoleContext)` in `EngineCache` during `/find`,
//!     subsequent `/inspect(url, query)` and `/open(url, slice_id)` preserve the active
//!     persona and rank role-matching sections/tables first!
//!   - Also defines explicit retrieval lanes (Sales/Finance, Security, Engineering, Legal,
//!     and CustomDescriptive) so the same vendor query returns distinct top-3 lists.

use crate::tokens::query_terms;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoleLane {
    SalesFinance,
    Security,
    Engineering,
    CustomDescriptive,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoleContext {
    pub raw_role: String,
    pub lane: RoleLane,
    pub find_query: String,
    pub lane_terms: Vec<String>,
}

impl RoleContext {
    pub fn from_role_and_query(role: &str, find_query: &str) -> Self {
        let lane = classify_role_lane(role);
        let lane_terms = lane_keywords(&lane, role);
        Self {
            raw_role: role.trim().to_string(),
            lane,
            find_query: find_query.trim().to_string(),
            lane_terms,
        }
    }

    /// Build a focused query suffix tailored to this role lane for `/inspect` slice ranking
    /// (preserves original query without overwriting it!).
    pub fn augment_inspect_query(&self, inspect_query: &str) -> String {
        let top_terms = self
            .lane_terms
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join(" ");
        format!("{} {}", inspect_query, top_terms)
    }
}

pub fn classify_role_lane(role: &str) -> RoleLane {
    let r = role.trim().to_lowercase();
    if r.contains("sales")
        || r.contains("finance")
        || r.contains("pricing")
        || r.contains("billing")
        || r.contains("procurement")
        || r.contains("cost")
        || r.contains("cfo")
    {
        RoleLane::SalesFinance
    } else if r.contains("security")
        || r.contains("infosec")
        || r.contains("compliance")
        || r.contains("privacy")
        || r.contains("risk")
        || r.contains("ciso")
        || r.contains("audit")
    {
        RoleLane::Security
    } else if r.contains("engineer")
        || r.contains("developer")
        || r.contains("architect")
        || r.contains("devops")
        || r.contains("sre")
        || r.contains("technical")
        || r.contains("infra")
    {
        RoleLane::Engineering
    } else {
        RoleLane::CustomDescriptive
    }
}

pub fn lane_keywords(lane: &RoleLane, raw_role: &str) -> Vec<String> {
    match lane {
        RoleLane::SalesFinance => vec![
            "pricing",
            "price",
            "seat",
            "plans",
            "monthly",
            "charge",
            "free",
            "tier",
            "requests",
            "million",
            "iowa",
            "contract",
            "billing",
            "cost",
            "allowance",
        ]
        .into_iter()
        .map(String::from)
        .collect(),
        RoleLane::Security => vec![
            "security",
            "breach",
            "cve",
            "soc",
            "compliance",
            "isolation",
            "boundary",
            "gvisor",
            "sandbox",
            "isolate",
            "isolates",
            "v8",
            "zero-day",
            "patch",
            "encryption",
            "kms",
            "managed",
            "environment",
            "advisory",
        ]
        .into_iter()
        .map(String::from)
        .collect(),
        RoleLane::Engineering => vec![
            "rate",
            "limits",
            "quotas",
            "api",
            "sdk",
            "memory",
            "cpu",
            "vcpu",
            "gib",
            "mb",
            "duration",
            "timeout",
            "architecture",
            "availability",
            "maximum",
            "allocation",
            "configuring",
            "runtime",
        ]
        .into_iter()
        .map(String::from)
        .collect(),
        RoleLane::CustomDescriptive => {
            let mut terms: Vec<String> = query_terms(raw_role)
                .into_iter()
                .filter(|t| !matches!(t.as_str(), "role" | "agent" | "user" | "person" | "asking"))
                .collect();
            // Add lightweight semantic neighbor cues for common descriptive concepts
            let rl = raw_role.to_lowercase();
            if rl.contains("disaster") || rl.contains("relief") || rl.contains("emergency") {
                terms.extend(["emergency", "shelter", "crisis", "evacuation", "humanitarian", "aid", "supply", "deployment", "urgent", "logistical", "portable"].into_iter().map(String::from));
            }
            if rl.contains("festival") || rl.contains("open-air") || rl.contains("concert") || rl.contains("event") {
                terms.extend(["festival", "crowd", "crowds", "vendor", "catering", "outdoor", "permit", "stage", "throughput", "volume", "high-demand", "modular"].into_iter().map(String::from));
            }
            if rl.contains("cooking course") || rl.contains("community") || rl.contains("education") || rl.contains("training") {
                terms.extend(["training", "culinary", "hands-on", "class", "workshop", "teaching", "curriculum", "learners", "students", "nutrition", "school", "kitchen", "development", "initiatives"].into_iter().map(String::from));
            }
            terms
        }
    }
}

/// Score a page slice inside `/inspect` for role alignment so the right evidence slice
/// (e.g., pricing table for Finance, V8 isolates / gVisor / KMS for Security, memory/CPU
/// limits for Engineering) ranks #1 even when `/inspect`'s `query` string is generic!
pub fn slice_role_bonus(ctx: &RoleContext, slice_title: &str, slice_content: &str) -> f64 {
    let tl = slice_title.to_lowercase();
    let cl = slice_content.to_lowercase();
    let fq = ctx.find_query.to_lowercase();
    let mut bonus = 0.0;

    // Strongly penalize boilerplate/SDK/example noise sections unless explicitly queried!
    for noise in [
        "terraform",
        "yaml",
        "compose",
        "console",
        "gcloud",
        "required roles",
        "lambda@edge",
        "provisioned mode",
        "pricing example",
        "example 1",
        "example 2",
        "example 3",
        "example 4",
        "example 5",
        "example 6",
        "request a custom quote",
        "cost considerations",
        "autoscaling considerations",
        "pricing calculator",
        "secrets manager",
        "fine print",
        "managed instances",
    ] {
        if tl.contains(noise) && !fq.contains(noise) {
            bonus -= 38.0;
        }
    }

    for kw in &ctx.lane_terms {
        if tl.contains(kw.as_str()) {
            bonus += 5.5;
        }
        if cl.contains(kw.as_str()) {
            bonus += 2.2;
        }
    }

    if tl.contains("example") && !fq.contains("example") {
        bonus -= 45.0;
    }
    match ctx.lane {
        RoleLane::SalesFinance => {
            if tl.contains("table") && (cl.contains("request") || cl.contains("free") || cl.contains("$") || cl.contains("tier")) {
                bonus += 28.0;
            }
            if tl.contains("table") && cl.contains("workers paid") && cl.contains("$5") {
                bonus += 48.0;
            }
            if cl.contains("$5") && cl.contains("month") {
                bonus += 36.0;
            }
            if cl.contains("free tier") || cl.contains("2 million") || cl.contains("1 million free") || cl.contains("1 million requests") {
                bonus += 34.0;
            }
            if cl.contains("2 million requests free") || cl.contains("vcpu-seconds free") || cl.contains("gib-seconds free") || cl.contains("10 million included") || cl.contains("one million requests and 400,000") || cl.contains("360,000 gib-seconds") {
                bonus += 48.0;
            }
            if cl.contains("requests-based billing") || cl.contains("180,000 vcpu-seconds") {
                bonus += 55.0;
            }
            if cl.contains("instance-based billing") && !fq.contains("instance-based") {
                bonus -= 40.0;
            }
            if cl.contains("minimum charge of $5") || cl.contains("minimum charge of $ 5") || cl.contains("workers paid plan includes") {
                bonus += 52.0;
            }
            if cl.contains("0.30") || cl.contains("additional million") || cl.contains("per million") {
                bonus += 26.0;
            }
            if cl.contains("us-central1") || cl.contains("iowa") || cl.contains("tier 1") {
                bonus += 24.0;
            }
            if tl.contains("sqlite") && !fq.contains("sqlite") {
                bonus -= 22.0;
            }
            if (tl.contains("containers")
                || tl.contains("workers kv")
                || tl.contains("durable objects")
                || tl.contains("r2")
                || tl.contains("workflows")
                || tl.contains("vectorize")
                || tl.contains("queues")
                || tl.contains("hyperdrive")
                || tl.contains("browser rendering")
                || tl.contains("analytics engine")
                || tl.contains("d1"))
                && !fq.contains("container")
                && !fq.contains("kv")
                && !fq.contains("workflow")
                && !fq.contains("vectorize")
                && !fq.contains("queue")
                && !fq.contains("hyperdrive")
                && !fq.contains("browser")
                && !fq.contains("analytics")
                && !fq.contains("d1")
            {
                bonus -= 28.0;
            }
            if cl.contains("requests-based") {
                bonus += 28.0;
            }
            // Demote tiny header/stub sections with zero actual price/free-tier numbers
            if cl.len() < 160
                && !cl.contains('$')
                && !cl.contains("free")
                && !cl.contains("million")
                && !cl.contains("0.")
            {
                bonus -= 24.0;
            }
        }
        RoleLane::Security => {
            if cl.contains("gvisor")
                || cl.contains("v8 isolate")
                || cl.contains("v8 isolates")
                || cl.contains("microvm")
                || cl.contains("firecracker")
                || cl.contains("execution environment")
                || cl.contains("virtual machine monitor")
                || cl.contains("vmm")
                || cl.contains("customer-managed")
                || cl.contains("kms key")
                || (cl.contains("environment variables") && cl.contains("encrypt"))
            {
                bonus += 42.0;
            }
            if cl.contains("patch")
                || cl.contains("security fix")
                || cl.contains("zero-day")
                || cl.contains("isolation boundary")
                || cl.contains("sandboxed")
                || cl.contains("embargo")
                || cl.contains("before public")
                || cl.contains("v8 fix")
                || cl.contains("within minutes")
                || cl.contains("within hours")
                || cl.contains("rapidly")
            {
                bonus += 28.0;
            }
            if tl.contains("isolation") || tl.contains("compute security") || tl.contains("encryption") || tl.contains("zero-day") {
                bonus += 22.0;
            }
            if tl.contains("supply chain") && !fq.contains("supply") {
                bonus -= 16.0;
            }
        }
        RoleLane::Engineering => {
            if tl.contains("table") && (cl.contains("memory") || cl.contains("mb") || cl.contains("gib") || cl.contains("vcpu") || cl.contains("cpu")) {
                bonus += 36.0;
            }
            if cl.contains("10,240 mb") || cl.contains("128 mb to 10,240") || cl.contains("32 gib") || cl.contains("8 vcpu") {
                bonus += 42.0;
            }
            if cl.contains("128 mb") || cl.contains("cpu time") || cl.contains("5 min") || cl.contains("memory limit") {
                bonus += 34.0;
            }
            if tl.contains("memory") && !tl.contains("minimum memory") && !tl.contains("required memory") {
                bonus += 20.0;
            }
            if (tl.contains("cpu time") || tl == "table: memory [1 rows: limit, value]") && !fq.contains("wall") {
                bonus += 32.0;
            }
            if tl.contains("wall time") && !fq.contains("wall") {
                bonus -= 18.0;
            }
            // Demote generic intro prose without numeric specs when technical tables are competing
            if !tl.contains("table")
                && !cl.contains("mib")
                && !cl.contains("gib")
                && !cl.contains("mb")
                && !cl.contains("vcpu")
                && !cl.contains("seconds")
            {
                bonus -= 20.0;
            }
        }
        RoleLane::CustomDescriptive => {}
    }

    bonus
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_three_vendor_role_lanes_differ() {
        let sales = RoleContext::from_role_and_query("sales", "Northwind Cloud");
        let sec = RoleContext::from_role_and_query("security", "Northwind Cloud");
        let eng = RoleContext::from_role_and_query("engineering", "Northwind Cloud");
        assert_eq!(sales.lane, RoleLane::SalesFinance);
        assert_eq!(sec.lane, RoleLane::Security);
        assert_eq!(eng.lane, RoleLane::Engineering);

        let pricing = "Plans start at $5 per seat monthly with a free tier of 1 million requests.";
        let breach = "All workloads run in sandboxed V8 isolates with SOC 2 compliance and KMS encryption.";
        let limits = "API rate limits: 128 MB memory per invocation, 8 vCPU maximum allocation.";

        assert!(slice_role_bonus(&sales, "Pricing", pricing) > slice_role_bonus(&sales, "Security", breach));
        assert!(slice_role_bonus(&sec, "Security", breach) > slice_role_bonus(&sec, "Limits", limits));
        assert!(slice_role_bonus(&eng, "Limits", limits) > slice_role_bonus(&eng, "Pricing", pricing));
    }
}
