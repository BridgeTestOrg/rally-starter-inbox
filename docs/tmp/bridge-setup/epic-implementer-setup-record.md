# Epic Implementer setup record

Written by `install epic-implementer` after approval. It holds the approved proposal and what each
write read back. It never holds a secret: credentials appear only as references.

## Approved proposal

- Repository: rally-starter-inbox
- Provider repository: BridgeTestOrg/rally-starter-inbox
- Bridge destination: https://bridgegpt-api.com
- Credential binding: credential_store:bapi:rally-starter-inbox
- proposal_digest: `02c8d29ef1804751c83741e09903b1e56fde12431f7c23929dfe3e5b8ee65631`

| Answer key | Decision | Approved effect |
|---|---|---|
| gate | approve | store_gate_and_defaults → repository_gate |
| dependency_install | keep | none |
| ci_database | keep | none |
| must_order_paths | keep | none |
| worker_database | keep | none |
| test_command | 1 test command given | qualify_saved_test_commands → repository_gate.local_commands (only_if_check_passes) |
| setup_pr | keep | none |
| merge_token | decline | none |
| reindex | keep | none |
| worker_mcp_grant | none selected | write_mcp_grant → mcp_grant |
| epic_server | none | write_epic_server_record → epic_server_record |
| epic_branch_ci | include | record_epic_branch_ci_decision → epic_branch_ci |
| approval_exemption | keep | none |
| launch_profile | skip | none |
| tool_visibility | approve | merge_profile_group → host_mcp_profile |

## Read-back

| Write | Status | Target | Detail |
|---|---|---|---|
| gate | in place | repository_gate |  |
| test_command | in place | repository_gate.local_commands |  |
| merge_token | declined | merge_token |  |
| worker_mcp_grant | in place | mcp_grant |  |
| epic_server | in place | epic_server_record |  |
| epic_branch_ci | in place | epic_branch_ci |  |
| approval_exemption | in place | github.rulesets |  |
| tool_visibility | in place | host_mcp_profile |  |

## Test trial

Passed the trial run. The test command is `cargo test --locked`.
