# Repository AI agent instructions

**Atto agent references** · [atto-root-prompt.md](https://gist.github.com/ORESoftware/5651b3aa82d77a4c41c7842771c267d0) · [atto-lang.md](https://gist.github.com/ORESoftware/cc7f76c0b74192c8101853693ad08cf5)


<!-- org-merge-review-policy:begin -->
Read and follow [atto-lang's canonical AGENTS.md](https://github.com/atto-lang/.github/blob/main/AGENTS.md). It supersedes the historical four-party and age-based approval policy.

- Draft recovery: promote after 72 consecutive hours in the current Draft cycle only when exact-head material tests have executed successfully, fresh labels contain no hold, and no hard safety restriction applies. A push does not reset the Draft clock.
- Ready admission: one actual independent GitHub APPROVED review from either `the1mills` (ID 2148448) or `ORESoftware` (ID 11139560), never the author, at any Ready age. Retain an effective approval after routine pushes; never fabricate or bypass a live GitHub restriction.
- Before merging, verify current tests, live GitHub protections, fresh labels, conflicts, and all competing Ready/Draft PRs, including applicable legacy counterparts. Reconcile conceptual overlaps and preserve unique improvements.
- `keep-as-draft`, `keep-draft`, `not-ready`, and explicit security holds block automated merging.
- Follow the [zero-step CI recovery runbook](https://github.com/atto-lang/.github/blob/main/governance/ci-zero-step-recovery.md). A carrier receipt is supplemental, not permission to bypass source-required checks or export private code.
- This repository's read-only verifier does not deploy or authorize a merge broker. The nightly parity controller remains review-only, never merges or self-approves, and never executes target repository code.
<!-- org-merge-review-policy:end -->

## AI authorship and model provenance

Follow the [canonical AttoLang policy](https://github.com/atto-lang/.github/blob/main/AGENTS.md#ai-authorship-and-model-provenance) on every AI-created or AI-assisted change.

- End each AI-assisted commit message with a blank line and these Git trailers, one per line. Replace placeholders with runtime-reported values. Use `unknown` for unavailable fields. Never infer a model from an account, tool, writing style or requested alias.

```text
AI-Participation: <assisted|generated>
AI-Assisted: true
AI-Provider: <provider>
AI-Model: <exact-model-id>
AI-Agent: <agent-or-harness>
AI-Role: <contribution>
AI-Attribution: self-reported
```

- Use `generated` for agent-authored changes and `assisted` for human-authored changes with material AI help. Human-only work may declare `none` without model fields. Missing evidence means unknown. Prefer trusted launcher or provider records to self-identification.
- In every PR you open or update, maintain an **AI provenance** section listing each contributor's provider, model, agent, role and evidence level. Distinguish who opened the PR from who wrote, tested, reviewed or integrated the change. Include a JSON object between `<!-- ai-provenance:start -->` and `<!-- ai-provenance:end -->` with `schema_version: 1`, `participation` and an `agents` array of provider, model, agent, role and attribution records. Include subagents. Identify your model in AI reviews separately.
- Apply the corresponding lowercase PR labels `ai:<participation>`, `ai-provider:<provider>`, `model:<model>`, `agent:<agent>`, `ai-role:<role>` and `provenance:self-reported`. Use `authorship:multi-model` for multiple contributing models. Never use review or approval labels for authorship. Preserve other contributors' labels and all governance holds. If labels are unavailable or unauthorized, record the missing labels in the PR and report the gap.
- Preserve attribution through amendments, rebases, cherry-picks, conflict resolution and squash merges. Retain each contributor's role and add your own. Never claim verified identity without independent evidence. Keep human Git identities intact and omit secrets, private prompts and sensitive identifiers. Attribution never substitutes for tests or approvals.
