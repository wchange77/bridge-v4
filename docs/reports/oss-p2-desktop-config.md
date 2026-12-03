# OSS P2：桌面动态配置交付与验证

Windows x64 的 Rust 全量校验、四项发布门禁、离线打包和两份安装包的 SHA-256 核验均通过。基线 `c3cf27c`，交付分支 `feat/oss-desktop-dynamic-config`。无新增依赖或安装包资源；不合并 `main`。

## 配置说明

- 模型地址优先取命令显式值，再取已保存的舰艇配置、桌面配置、`BRIDGE_BRAIN_URL`。无地址时不会发起模型请求：差异用静态规则解释，明确的快捷命令按本机规则识别，其余由用户选择。HTTP 只允许回环、RFC 1918 或 Tailscale CGNAT；无凭证 HTTPS 可手动配置。
- 桌面状态目录可用 `BRIDGE_DESKTOP_STATE_DIR` 指定。在其中的 `desktop-config.json` 设置 `local_llm_url` 或 `agentd_url`。网络守护进程也可用 `BRIDGE_AGENTD_URL` 指定，必须是无凭证的回环源地址；不配置时使用可用的本机工具，不假定个人工具目录或默认服务端口。
- `vessel_parse_join_bundle` 只解析 `bridge-vessel-join-v1`，不建立连接。项目项是 `project_id` 与 `repo`，不从包导入设备令牌、成员令牌或本机路径。清理验签公钥是 64 位十六进制。连入舰艇后，仅持久化舰艇源地址和模型地址；没有手填配置时，可以采纳已验证舰艇通告的局域网模型地址。旧舰艇的 404 不影响连接。
- 发布预检要求 `brain.rs` 的固定服务 URL 列表为空。隐私门禁扫描可发布的仓库文本；匹配仅输出文件、行号与规则，凭证文件按名称拦截而不打开。上游测试、示例和文档的例外按文件、规则、整行摘要与出现次数固定，不能把同类新增内容一并放行。

## Windows 实机结果

| 验收 | 结果 |
| --- | --- |
| Rust 全量 | 117 通过，0 失败，0 告警；4 个外部服务用例按原有标记跳过 |
| 发布预检与脚本 | 四项命令均退出 0；15 项脚本测试通过；无未批准隐私发现 |
| 原生离线打包 | MSI 与 NSIS 安装包均生成，`-VerifyDirectory` 退出 0；MSI 文件表通过 |
| SHA-256 | 两份安装包同时通过发布验证和独立 `Get-FileHash` 复算 |
| Windows / Unix | Windows 已实际编译打包；`rustfmt --edition 2024 --config skip_children=true --emit stdout` 对 49 个 Rust 源文件退出 0，涵盖 Unix 条件代码的语法。未在 macOS 实机构建 |
| 依赖与 Git | 四个依赖文件与基线逐字节无改动；M5 收口和最终提交分别检查工作区 |

全量编译发现两个上游可选冒烟测试使用了临时路径的借用，已改用标准临时目录创建接口。全量 Rust 按本机串行执行（`RUST_TEST_THREADS=1`），测试不继承个人或系统 Git 配置（`GIT_CONFIG_GLOBAL=NUL`、`GIT_CONFIG_NOSYSTEM=1`）。Cargo 缓存、临时目录和安装包均保存在独立的数据盘目录。主动连接真实模型或私人账号、安装应用和运行 Cage 不在本次验证范围。

## 原始命令输出

以下只脱敏宿主机路径和一条上游 URL 测试夹具的 userinfo，并去除终端行尾填充。Windows 安装包输出目录用 `<RELEASE_DIR>` 代表。

<details>
<summary>Rust 全量：退出 0</summary>

```text
$ cargo test --locked --manifest-path desktop/src-tauri/Cargo.toml
   Compiling bridge-v4-desktop v0.1.0 (<CHECKOUT>\desktop\src-tauri)
    Finished `test` profile [unoptimized + debuginfo] target(s) in 25.58s
     Running unittests src\lib.rs (<BUILD_CACHE>\target\debug\deps\bridge_v4_desktop-05fb156ecab5746f.exe)

running 112 tests
test agy::tests::validator_blocks_reverse_proxy_and_system_prompt_injection_variants ... ok
test agy::tests::validator_enforces_all_compliance_redlines ... ok
test brain::tests::cancel_drops_the_late_answer_and_does_not_retry ... ok
test brain::tests::cold_start_waits_65_seconds_before_retrying_and_can_succeed ... ok
test brain::tests::explain_diff_cache_deduplicates_model_calls_expires_and_never_bypasses_redaction ... ok
test brain::tests::explain_diff_calls_karpo_with_retry_guards_secrets_and_falls_back_offline ... ok
test brain::tests::offline_static_diff_engine_detects_lockfile_acl_sql_unsafe_and_large_deletions ... ok
test brain::tests::real_karpo_classification ... ignored, opt-in LAN Karpo smoke; check the on-demand proxy is stopped first
test brain::tests::retries_once_and_accepts_only_the_choice_contract ... ok
test brain::tests::two_cold_start_timeouts_end_without_a_third_call ... ok
test brain::tests::unconfigured_brain_uses_offline_diff_and_exact_shortcuts ... ok
test brain::tests::validates_model_addresses_and_resolves_configuration_in_order ... ok
test bundle_handover::tests::an_increment_cannot_carry_a_secret_in_an_ordinary_file_or_deleted_history ... ok
test bundle_handover::tests::batonbox_three_action_conflicts_multi_round_stability_and_one_click_strip ... ok
test bundle_handover::tests::handover_rescan_refuses_a_legacy_increment_with_a_secret ... ok
test bundle_handover::tests::incremental_bundle_self_heals_corruption_and_enforces_quota ... ok
test bundle_handover::tests::secrets_and_internal_address_redaction_covers_extended_token_and_network_variants ... ok
test bundle_handover::tests::verifies_full_incremental_and_rejects_rewritten_history ... ok
test desk::tests::monitor_reports_dirty_only_when_slot_state_changes ... ok
test egress::tests::both_ip_and_asn_must_match_and_loss_trips ... ok
test egress::tests::egress_validates_public_ipv4_ipv6_and_trips_on_every_drift_and_jitter_boundary ... ok
test egress::tests::from_proxy_url_handles_valid_geoip_redirects_oversized_and_jitter ... ok
test git::tests::classifies_diff_lines_matching_frontend_rules ... ok
test git::tests::is_work_id_enforces_lowercase_hex_and_real_calendar_dates ... ok
test git::tests::private_path_blocks_private_segments_and_allows_macos_canonical_var_tmp_only_on_macos ... ok
test git::tests::slices_diff_window_with_safe_boundaries ... ok
test git::tests::summarize_diff_counts_files_lines_and_flags_security_migration_and_large_deletes ... ok
test git::tests::working_diff_window_caches_slices_and_invalidates_on_force_or_index_change ... ok
test guard::tests::corrupt_audit_recovery_keeps_known_risks_and_requires_confirmation ... ok
test guard::tests::guard_concurrent_threads_preserve_all_events_under_file_lock ... ok
test guard::tests::guard_enforces_sensitive_probe_escalation_and_bulk_or_rapid_clean_and_rolls_at_500 ... ok
test guard::tests::recall_inlines_small_text_and_spills_large_utf8_with_safe_pagination ... ok
test health::tests::clean_volumes_drops_negative_readonly_tiny_and_duplicate_fsid_volumes ... ok
test health::tests::live_health_and_vitals_serialize_zero_paths_usernames_hostnames_or_credentials ... ok
test health::tests::preview_whitelists_numbers_and_rejects_six_private_classes ... ok
test health::tests::real_report_matches_preview_and_opt_out_survives_a_reconnect ... ok
test local_clean::paths::tests::fingerprint_reuses_thread_local_buffer_consistently_across_large_and_small_files ... ok
test local_clean::tests::defaults_closed_and_never_moves_before_local_confirmation ... ok
test local_clean::tests::multi_step_guard_blocks_after_sensitive_probes_and_requires_confirm_for_bulk_or_rapid_clean ... ok
test local_clean::tests::ntfs::case_insensitive_collision_blocks_undo_without_overwriting_either_copy ... ok
test local_clean::tests::ntfs::cross_drive_move_is_rejected_before_creating_a_target ... ok
test local_clean::tests::ntfs::nested_reparse_components_and_file_links_are_denied ... ok
test local_clean::tests::ntfs::second_file_sharing_conflict_rolls_back_the_first_move ... ok
test local_clean::tests::ntfs::two_concurrent_moves_share_one_winner_and_the_same_file_identity ... ok
test local_clean::tests::ntfs::verbatim_long_path_readonly_file_moves_and_undo_preserves_attributes ... ok
test local_clean::tests::ntfs::windows_ntfs_boundary_matrix_runs_1080_real_cases ... ok
test local_clean::tests::partially_moved_prepared_batch_survives_restart_without_a_moved_receipt ... ok
test local_clean::tests::rejects_credentials_private_repos_and_outside_paths ... ok
test local_clean::tests::revocation_invalidates_a_prepared_local_ticket ... ok
test local_clean::tests::same_bytes_in_a_replacement_file_do_not_authorize_a_move ... ok
test local_clean::tests::same_volume_rename_persists_manifest_and_undo_never_overwrites ... ok
test local_clean::tests::verifies_blake2b_again_after_user_confirmation ... ok
test local_clean::tests::windows_junction_cannot_redirect_a_source_or_quarantine_directory ... ok
test local_clean::wire::tests::alias_key_uses_domain_separated_sha256_not_raw_ed25519_seed ... ok
test local_clean::wire::tests::forged_tampered_wrong_device_old_grant_and_expired_manifests_never_claim_or_move ... ok
test local_clean::wire::tests::legacy_raw_seed_index_smoothly_migrates_and_preserves_trash_undo_and_receipts ... ok
test local_clean::wire::tests::rejected_or_unconfirmed_claim_never_moves_and_only_ambiguous_claim_queues_decline ... ok
test loopback::tests::rejects_oversized_malformed_and_slow_local_requests ... ok
test loopback::tests::serves_only_loopback_and_checks_host_origin_and_token ... ok
test net::tests::agentd_loopback_client_and_action_header_work_end_to_end ... ok
test net::tests::base64url_matches_kit_proxy_argv64 ... ok
test net::tests::configured_but_unreachable_proxy_never_uses_the_direct_route ... ok
test net::tests::egress_group_select_requires_explicit_confirm_and_heal_blocks_down ... ok
test net::tests::optional_agentd_requires_a_loopback_origin_and_skips_unconfigured_calls ... ok
test net::tests::parameter_validation_rejects_injection_and_dangerous_tailscale_actions ... ok
test net::tests::parses_agentd_net_without_leaking_secrets_and_detects_exit_loop ... ok
test net::tests::parses_raw_tailscale_status_and_cli_probe_outputs ... ok
test net::tests::platform_discovery_is_clean_across_targets ... ok
test net::tests::proxy_timeout_then_healthy_response_recovers_within_one_budget ... ok
test net::tests::stalled_agentd_leaves_time_for_the_cli_diagnostic ... ok
test orca::tests::agy_partner_roundtrips_and_builds_safe_command ... ok
test orca::tests::mailbox_latches_at_sixteen_messages_and_four_rounds ... ok
test orca::tests::two_worktree_scopes_must_be_relative_and_disjoint ... ok
test osc::tests::ignores_titles_child_records_and_overlong_frames ... ok
test osc::tests::reads_split_bel_and_st_terminated_frames ... ok
test pow::tests::only_two_distinct_blind_passes_for_the_verified_head_unlock_submission ... ok
test prisoner::cage::tests::status_parser_ignores_detail_lines_and_requires_a_known_banner ... ok
test prisoner::cage::tests::update_check_enforces_strict_semver_precedence_and_rejects_edge_cases ... ok
test prisoner::cage::tests::update_notice_accepts_only_available_versions ... ok
test prisoner::tests::cage_crash_recovery_keeps_the_gate_during_stop_and_on_unconfirmed_status ... ok
test prisoner::tests::code_expires_at_ten_seconds_and_only_same_runner_can_retry_for_thirty ... ok
test prisoner::tests::egress_jitter_and_recovery_flap_keep_slot_frozen_until_confirmed_stop ... ok
test prisoner::tests::external_runner_needs_the_approved_shared_commit_before_getting_a_lease ... ok
test prisoner::tests::only_explicit_commercial_bindings_can_share_active_slots ... ok
test prisoner::tests::only_one_personal_reservation_survives_a_concurrent_start ... ok
test prisoner::tests::personal_lock_missing_permission_contention_and_stale_residue_report_friendly_chinese ... ok
test prisoner::tests::proxy_loss_and_each_kind_of_drift_revoke_lease_and_keep_the_slot_until_confirmed_stop ... ok
test prisoner::tests::separate_sessions_are_fenced_even_after_the_owner_crashes ... ok
test terminal::batch_tests::coalesces_small_writes_within_window_and_flushes_tail_on_close ... ok
test terminal::batch_tests::extract_tool_summary_reads_ansi_tail_without_mutating_stream_and_respects_test_view ... ok
test terminal::batch_tests::flushes_immediately_at_max_bytes_with_contiguous_offsets ... ok
test terminal::batch_tests::slow_consumer_keeps_all_12_mib_and_respects_batch_capacity ... ok
test terminal::properties::fixed_seed_stream_properties_cover_20000_cases ... ok
test terminal::summary::tests::terminal_tools_use_anchored_counts_and_ignore_unrelated_failures ... ok
test terminal::summary::tests::windows_git_stat_and_private_or_stale_lines ... ok
test terminal::windows_tests::file_and_process_handles_return_to_baseline_after_500_cycles ...
running 1 test
win32-handle-stress cycles=500 handles_before=152 handles_after=152 delta=0
test terminal::windows_tests::file_and_process_handles_return_to_baseline_after_500_cycles ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 111 filtered out; finished in 25.38s

ok
test terminal::windows_tests::native_conpty_50_mib_survives_backpressure_and_500_resizes ...
running 1 test
conpty-throughput payload_bytes=52428800 raw_bytes=52736358 emitted_bytes=52736358 resize_calls=500 flushes=1614 elapsed_ms=5522 mib_per_second=9.05 p99_flush_ms=8.645 peak_working_set_bytes=23584768 peak_growth_bytes=2756608 raw_sha256=74796219a909266f500bd42bc166fe4234c03904d885fd279d91fa0cb564d14e emitted_sha256=74796219a909266f500bd42bc166fe4234c03904d885fd279d91fa0cb564d14e
test terminal::windows_tests::native_conpty_50_mib_survives_backpressure_and_500_resizes ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 111 filtered out; finished in 5.73s

ok
test terminal::windows_tests::native_job_stops_current_and_all_nested_trees_for_100_rounds ...
running 1 test
conpty-job rounds=100 stop_one=100 stop_all=100 checked_pids=2398 surviving_pids=0 handles_before=138 handles_after=138 delta=0 elapsed_ms=142740
test terminal::windows_tests::native_job_stops_current_and_all_nested_trees_for_100_rounds ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 111 filtered out; finished in 144.42s

ok
test vessel::join_tests::join_info_is_optional_authenticated_and_only_model_settings_are_saved ... ok
test vessel::join_tests::parses_only_portable_join_bundles ... ok
test vessel::launch::tests::pending_key_replays_after_reopen_and_consumed_launch_is_fenced ... ok
test vessel::tests::enforces_project_and_member_and_rejects_replaced_confirmation ... ok
test vessel_client::link::loopback_tests::cancelling_an_idle_stream_closes_the_loopback_connection ... ok
test vessel_client::link::loopback_tests::five_hundred_flaps_keep_one_cursor_and_leave_no_live_tasks ... ok
test vessel_client::link::loopback_tests::half_open_sse_and_dropped_poll_resume_with_one_delivery_per_sequence ... ok
test vessel_client::link::loopback_tests::honors_retry_after_on_429_502_and_503_on_both_transports ... ok
test vessel_client::link::loopback_tests::malformed_and_stalled_sse_never_advance_a_committed_cursor ... ok
test vessel_client::link::loopback_tests::poll_waits_for_a_cooldown_extended_while_it_sleeps ... ok
test vessel_client::link::loopback_tests::retry_doubles_caps_and_resets_after_success ... ok
test vessel_client::link::loopback_tests::server_cooldown_fences_sse_and_poll_for_the_same_project ... ok
test vessel_client::link::tests::fragmented_sse_checks_batch_order_and_last_id ... ok
test vessel_client::request_keeps_bearer_on_configured_origin ... ok

test result: ok. 111 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 1039.55s

     Running unittests src\bin\cell-runner.rs (<BUILD_CACHE>\target\debug\deps\cell_runner-68a5729e2e4e42d7.exe)

running 2 tests
test cell_runner_fixture_child ... ok
test cell_runner_process_waits_resumes_and_reaps_the_tree_after_lease_loss ... ok

test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 7.04s

     Running tests\live_stage_a_smoke.rs (<BUILD_CACHE>\target\debug\deps\live_stage_a_smoke-df1695e9f14d78c6.exe)

running 3 tests
test live_agy_acp_stdio_startup_and_clean_eof_smoke ... ignored, requires local agy CLI with ACP stdio support
test live_agy_probe_and_delegate_smoke ... ignored, requires local agy CLI with active personal login
test live_karpo_4b_explain_diff_and_classify_smoke ... ignored, requires model service configured via BRIDGE_BRAIN_URL

test result: ok. 0 passed; 0 failed; 3 ignored; 0 measured; 0 filtered out; finished in 0.00s

     Running tests\live_vessel.rs (<BUILD_CACHE>\target\debug\deps\live_vessel-fb80e7f8ed23c9c0.exe)

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

     Running tests\soak_and_recovery.rs (<BUILD_CACHE>\target\debug\deps\soak_and_recovery-daf7e3f04a52ad87.exe)

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

     Running tests\vessel_contract.rs (<BUILD_CACHE>\target\debug\deps\vessel_contract-9d0e4af576db4a87.exe)

running 4 tests
test authenticated_kernel_and_intel_wire_contracts ... ok
test launch_uses_device_scope_write_header_and_identical_key_for_replay ... ok
test no_credentials_reach_a_redirected_origin_for_device_member_or_intel ... ok
test recall_handover_and_call_audit_wire_contracts ... ok

test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.03s

   Doc-tests bridge_v4_desktop

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
```

</details>

<details>
<summary>发布预检：退出 0</summary>

```text
$ cd desktop && node scripts/release-preflight.mjs
{
  "schema": 1,
  "passed": true,
  "app": {
    "name": "bridge-v4-desktop",
    "version": "0.1.0",
    "tauri": "2.13.0"
  },
  "security": {
    "csp": "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; font-src 'self'; img-src 'self' data:; connect-src 'self' ipc: http://ipc.localhost",
    "endpoints": {
      "src-tauri/src/bin/cell-runner.rs": [
        "http://127.0.0.1:PORT",
        "http://127.0.0.1:{port}/fixture/egress"
      ],
      "src-tauri/src/brain.rs": [],
      "src-tauri/src/egress.rs": [
        "https://api.ip.sb/geoip"
      ],
      "src-tauri/src/vessel_client.rs": [
        "//127.0.0.1:49153/status",
        "http://127.0.0.1:49152/",
        "http://127.0.0.1:49152/status"
      ]
    },
    "cage_release": "https://github.com/Lee-xeo/Claude-Cage/releases/tag/v0.2.3",
    "capabilities": {
      "identifier": "main",
      "windows": [
        "main"
      ],
      "permissions": [
        "core:event:allow-listen",
        "core:event:allow-unlisten"
      ]
    }
  },
  "distribution": null,
  "sbom": {
    "schema": 1,
    "violations": 0,
    "project": {
      "name": "bridge-v4-desktop",
      "version": "0.1.0"
    },
    "bundle": {
      "base": {
        "active": true,
        "targets": "all",
        "icon": [
          "icons/icon.png",
          "icons/icon.ico",
          "icons/icon.icns"
        ]
      },
      "linux": {
        "targets": [
          "deb"
        ]
      },
      "windows": {
        "windows": {
          "webviewInstallMode": {
            "type": "skip"
          }
        }
      }
    },
    "locks": {
      "cargo_sha256": "bff0a18e0268425401a07255cee9caaf93c20706bcc664beed4b606af10ba315",
      "npm_sha256": "ea054a268c4d764d475a5b3b6cf2fb69b1d78316575318c07e461d5b4afc2b72"
    },
    "cargo": {
      "x86_64-unknown-linux-gnu": [
        {
          "name": "adler2",
          "version": "2.0.1",
          "license": "0BSD OR MIT OR Apache-2.0"
        },
        {
          "name": "aho-corasick",
          "version": "1.1.5",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "alloc-no-stdlib",
          "version": "3.0.0",
          "license": "BSD-3-Clause"
        },
        {
          "name": "alloc-stdlib",
          "version": "0.3.0",
          "license": "BSD-3-Clause"
        },
        {
          "name": "ambient-authority",
          "version": "0.0.2",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "anyhow",
          "version": "1.0.104",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "async-broadcast",
          "version": "0.7.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "async-channel",
          "version": "2.5.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "async-executor",
          "version": "1.14.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "async-io",
          "version": "2.6.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "async-lock",
          "version": "3.5.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "async-process",
          "version": "2.5.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "async-recursion",
          "version": "1.2.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "async-signal",
          "version": "0.2.14",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "async-task",
          "version": "4.7.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "async-trait",
          "version": "0.1.92",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "atk-sys",
          "version": "0.19.0",
          "license": "MIT"
        },
        {
          "name": "atk",
          "version": "0.19.0",
          "license": "MIT"
        },
        {
          "name": "atomic-waker",
          "version": "1.1.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "autocfg",
          "version": "1.5.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "axum-core",
          "version": "0.5.6",
          "license": "MIT"
        },
        {
          "name": "axum",
          "version": "0.8.9",
          "license": "MIT"
        },
        {
          "name": "base64",
          "version": "0.22.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "base64",
          "version": "0.23.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "bit-set",
          "version": "0.11.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "bit-vec",
          "version": "0.10.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "bitflags",
          "version": "1.3.2",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "bitflags",
          "version": "2.13.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "blake2",
          "version": "0.10.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "block-buffer",
          "version": "0.10.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "block-buffer",
          "version": "0.12.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "blocking",
          "version": "1.7.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "brotli-decompressor",
          "version": "6.2.0",
          "license": "BSD-3-Clause/MIT"
        },
        {
          "name": "brotli",
          "version": "9.1.1",
          "license": "BSD-3-Clause AND MIT"
        },
        {
          "name": "bs58",
          "version": "0.5.1",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "byteorder",
          "version": "1.5.0",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "bytes",
          "version": "1.12.2",
          "license": "MIT"
        },
        {
          "name": "cairo-rs",
          "version": "0.22.11",
          "license": "MIT"
        },
        {
          "name": "cairo-sys-rs",
          "version": "0.22.9",
          "license": "MIT"
        },
        {
          "name": "camino",
          "version": "1.2.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "cap-fs-ext",
          "version": "4.0.3",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "cap-primitives",
          "version": "4.0.3",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "cap-std",
          "version": "4.0.3",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "cargo_metadata",
          "version": "0.23.1",
          "license": "MIT"
        },
        {
          "name": "cargo_toml",
          "version": "1.0.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "cargo-platform",
          "version": "0.3.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "cc",
          "version": "1.12.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "cfb",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "cfg_aliases",
          "version": "0.1.1",
          "license": "MIT"
        },
        {
          "name": "cfg_aliases",
          "version": "0.2.2",
          "license": "MIT"
        },
        {
          "name": "cfg-expr",
          "version": "0.20.11",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "cfg-if",
          "version": "1.0.5",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "chacha20",
          "version": "0.10.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "chrono",
          "version": "0.4.45",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "concurrent-queue",
          "version": "2.5.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "const-oid",
          "version": "0.10.3",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "cookie",
          "version": "0.18.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "cpufeatures",
          "version": "0.3.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "crc32fast",
          "version": "1.5.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "crossbeam-channel",
          "version": "0.5.17",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "crossbeam-utils",
          "version": "0.8.23",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "crossterm",
          "version": "0.29.0",
          "license": "MIT"
        },
        {
          "name": "crypto-common",
          "version": "0.1.7",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "crypto-common",
          "version": "0.2.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "cssparser-macros",
          "version": "0.7.1",
          "license": "MPL-2.0"
        },
        {
          "name": "cssparser",
          "version": "0.38.0",
          "license": "MPL-2.0"
        },
        {
          "name": "ctor",
          "version": "1.0.13",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "darling_core",
          "version": "0.24.1",
          "license": "MIT"
        },
        {
          "name": "darling_macro",
          "version": "0.24.1",
          "license": "MIT"
        },
        {
          "name": "darling",
          "version": "0.24.1",
          "license": "MIT"
        },
        {
          "name": "dbus",
          "version": "0.9.12",
          "license": "Apache-2.0/MIT"
        },
        {
          "name": "defmt-macros",
          "version": "1.2.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "defmt-parser",
          "version": "1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "defmt",
          "version": "1.2.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "deranged",
          "version": "0.5.9",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "derive_more-impl",
          "version": "2.1.1",
          "license": "MIT"
        },
        {
          "name": "derive_more",
          "version": "2.1.1",
          "license": "MIT"
        },
        {
          "name": "digest",
          "version": "0.10.7",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "digest",
          "version": "0.11.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "dirs-sys",
          "version": "0.5.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "dirs",
          "version": "7.0.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "displaydoc",
          "version": "0.2.7",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "dlopen2_derive",
          "version": "0.4.3",
          "license": "MIT"
        },
        {
          "name": "dlopen2",
          "version": "0.8.2",
          "license": "MIT"
        },
        {
          "name": "document-features",
          "version": "0.2.12",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "dom_query",
          "version": "0.30.0",
          "license": "MIT"
        },
        {
          "name": "downcast-rs",
          "version": "1.2.1",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "dpi",
          "version": "0.1.2",
          "license": "Apache-2.0 AND MIT"
        },
        {
          "name": "dtoa-short",
          "version": "0.3.5",
          "license": "MPL-2.0"
        },
        {
          "name": "dtoa",
          "version": "1.0.11",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "dunce",
          "version": "1.0.5",
          "license": "CC0-1.0 OR MIT-0 OR Apache-2.0"
        },
        {
          "name": "dyn-clone",
          "version": "1.0.20",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "embed-resource",
          "version": "3.0.12",
          "license": "MIT"
        },
        {
          "name": "endi",
          "version": "1.1.1",
          "license": "MIT"
        },
        {
          "name": "enumflags2_derive",
          "version": "0.7.12",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "enumflags2",
          "version": "0.7.12",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "equivalent",
          "version": "1.0.3",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "erased-serde",
          "version": "0.4.11",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "errno",
          "version": "0.3.15",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "event-listener-strategy",
          "version": "0.5.4",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "event-listener",
          "version": "5.4.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "fastrand",
          "version": "2.5.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "fdeflate",
          "version": "0.3.7",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "field-offset",
          "version": "0.3.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "filedescriptor",
          "version": "0.8.3",
          "license": "MIT"
        },
        {
          "name": "find-msvc-tools",
          "version": "0.1.16",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "flate2",
          "version": "1.1.11",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "fnv",
          "version": "1.0.7",
          "license": "Apache-2.0 / MIT"
        },
        {
          "name": "foldhash",
          "version": "0.2.0",
          "license": "Zlib"
        },
        {
          "name": "form_urlencoded",
          "version": "1.2.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "fs-set-times",
          "version": "0.20.3",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "futures-channel",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-core",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-executor",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-io",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-lite",
          "version": "2.6.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "futures-macro",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-sink",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-task",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-util",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "gdk-pixbuf-sys",
          "version": "0.22.9",
          "license": "MIT"
        },
        {
          "name": "gdk-pixbuf",
          "version": "0.22.11",
          "license": "MIT"
        },
        {
          "name": "gdk-sys",
          "version": "0.19.0",
          "license": "MIT"
        },
        {
          "name": "gdk",
          "version": "0.19.0",
          "license": "MIT"
        },
        {
          "name": "gdkwayland-sys",
          "version": "0.19.0",
          "license": "MIT"
        },
        {
          "name": "gdkx11-sys",
          "version": "0.19.0",
          "license": "MIT"
        },
        {
          "name": "gdkx11",
          "version": "0.19.0",
          "license": "MIT"
        },
        {
          "name": "generic-array",
          "version": "0.14.7",
          "license": "MIT"
        },
        {
          "name": "getrandom",
          "version": "0.2.17",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "getrandom",
          "version": "0.3.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "getrandom",
          "version": "0.4.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "gio-sys",
          "version": "0.22.11",
          "license": "MIT"
        },
        {
          "name": "gio",
          "version": "0.22.11",
          "license": "MIT"
        },
        {
          "name": "glib-macros",
          "version": "0.22.11",
          "license": "MIT"
        },
        {
          "name": "glib-sys",
          "version": "0.22.11",
          "license": "MIT"
        },
        {
          "name": "glib",
          "version": "0.22.11",
          "license": "MIT"
        },
        {
          "name": "glob",
          "version": "0.3.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "gobject-sys",
          "version": "0.22.9",
          "license": "MIT"
        },
        {
          "name": "gtk-sys",
          "version": "0.19.0",
          "license": "MIT"
        },
        {
          "name": "gtk",
          "version": "0.19.0",
          "license": "MIT"
        },
        {
          "name": "gtk3-macros",
          "version": "0.19.0",
          "license": "MIT"
        },
        {
          "name": "hashbrown",
          "version": "0.12.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "hashbrown",
          "version": "0.17.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "heck",
          "version": "0.5.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "hex",
          "version": "0.4.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "html5ever",
          "version": "0.40.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "http-body-util",
          "version": "0.1.5",
          "license": "MIT"
        },
        {
          "name": "http-body",
          "version": "1.1.0",
          "license": "MIT"
        },
        {
          "name": "http",
          "version": "1.5.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "httparse",
          "version": "1.10.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "httpdate",
          "version": "1.0.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "hybrid-array",
          "version": "0.4.15",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "hyper-rustls",
          "version": "0.27.10",
          "license": "Apache-2.0 OR ISC OR MIT"
        },
        {
          "name": "hyper-util",
          "version": "0.1.21",
          "license": "MIT"
        },
        {
          "name": "hyper",
          "version": "1.13.0",
          "license": "MIT"
        },
        {
          "name": "iana-time-zone",
          "version": "0.1.65",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "ico",
          "version": "0.6.0",
          "license": "MIT"
        },
        {
          "name": "icu_collections",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_locale_core",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_normalizer_data",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_normalizer",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_properties_data",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_properties",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_provider",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "ident_case",
          "version": "1.0.1",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "idna_adapter",
          "version": "1.2.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "idna",
          "version": "1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "indexmap",
          "version": "1.9.3",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "indexmap",
          "version": "2.14.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "infer",
          "version": "0.22.0",
          "license": "MIT"
        },
        {
          "name": "io-extras",
          "version": "0.19.0",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "io-lifetimes",
          "version": "2.0.4",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "io-lifetimes",
          "version": "3.0.1",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "ipnet",
          "version": "2.12.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "itoa",
          "version": "1.0.19",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "javascriptcore-rs-sys",
          "version": "2.0.0",
          "license": "MIT"
        },
        {
          "name": "javascriptcore-rs",
          "version": "2.0.0",
          "license": "MIT"
        },
        {
          "name": "jiff-core",
          "version": "0.1.2",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "jiff",
          "version": "0.2.39",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "json-patch",
          "version": "5.0.0",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "jsonptr",
          "version": "0.8.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "keyboard-types",
          "version": "0.8.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "libappindicator-sys",
          "version": "0.10.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "libappindicator",
          "version": "0.10.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "libc",
          "version": "0.2.191",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "libdbus-sys",
          "version": "0.2.7",
          "license": "Apache-2.0/MIT"
        },
        {
          "name": "libloading",
          "version": "0.9.1",
          "license": "ISC"
        },
        {
          "name": "linux-raw-sys",
          "version": "0.12.1",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "litemap",
          "version": "0.8.3",
          "license": "Unicode-3.0"
        },
        {
          "name": "litrs",
          "version": "1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "lock_api",
          "version": "0.4.14",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "log",
          "version": "0.4.35",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "lru-slab",
          "version": "0.1.3",
          "license": "MIT OR Apache-2.0 OR Zlib"
        },
        {
          "name": "markup5ever",
          "version": "0.40.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "matchit",
          "version": "0.8.4",
          "license": "MIT AND BSD-3-Clause"
        },
        {
          "name": "maybe-owned",
          "version": "0.3.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "memchr",
          "version": "2.8.3",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "memoffset",
          "version": "0.9.1",
          "license": "MIT"
        },
        {
          "name": "mime",
          "version": "0.3.18",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "miniz_oxide",
          "version": "0.8.9",
          "license": "MIT OR Zlib OR Apache-2.0"
        },
        {
          "name": "miniz_oxide",
          "version": "0.9.1",
          "license": "MIT OR Zlib OR Apache-2.0"
        },
        {
          "name": "mio",
          "version": "1.2.5",
          "license": "MIT"
        },
        {
          "name": "muda",
          "version": "0.22.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "new_debug_unreachable",
          "version": "1.0.6",
          "license": "MIT"
        },
        {
          "name": "nix",
          "version": "0.28.0",
          "license": "MIT"
        },
        {
          "name": "notify-rust",
          "version": "4.19.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "num-conv",
          "version": "0.2.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "num-traits",
          "version": "0.2.19",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "once_cell",
          "version": "1.21.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "option-ext",
          "version": "0.2.0",
          "license": "MPL-2.0"
        },
        {
          "name": "ordered-stream",
          "version": "0.2.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "pango-sys",
          "version": "0.22.11",
          "license": "MIT"
        },
        {
          "name": "pango",
          "version": "0.22.9",
          "license": "MIT"
        },
        {
          "name": "parking_lot_core",
          "version": "0.9.12",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "parking_lot",
          "version": "0.12.5",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "parking",
          "version": "2.2.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "percent-encoding",
          "version": "2.3.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "phf_codegen",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "phf_generator",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "phf_macros",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "phf_shared",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "phf",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "pin-project-lite",
          "version": "0.2.18",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "piper",
          "version": "0.2.5",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "pkg-config",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "plist",
          "version": "1.10.3",
          "license": "MIT"
        },
        {
          "name": "png",
          "version": "0.18.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "polling",
          "version": "3.11.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "portable-pty",
          "version": "0.9.0",
          "license": "MIT"
        },
        {
          "name": "potential_utf",
          "version": "0.1.6",
          "license": "Unicode-3.0"
        },
        {
          "name": "powerfmt",
          "version": "0.2.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "precomputed-hash",
          "version": "0.1.1",
          "license": "MIT"
        },
        {
          "name": "proc-macro-crate",
          "version": "3.5.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "proc-macro2",
          "version": "1.0.107",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "quick-xml",
          "version": "0.42.0",
          "license": "MIT"
        },
        {
          "name": "quinn-proto",
          "version": "0.11.19",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "quinn-udp",
          "version": "0.5.16",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "quinn",
          "version": "0.11.12",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "quote",
          "version": "1.0.47",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "rand_core",
          "version": "0.10.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "rand_pcg",
          "version": "0.10.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "rand",
          "version": "0.10.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "raw-window-handle",
          "version": "0.6.2",
          "license": "MIT OR Apache-2.0 OR Zlib"
        },
        {
          "name": "ref-cast-impl",
          "version": "1.0.27",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "ref-cast",
          "version": "1.0.27",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "regex-automata",
          "version": "0.4.19",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "regex-syntax",
          "version": "0.8.12",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "regex",
          "version": "1.13.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "reqwest",
          "version": "0.12.28",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "ring",
          "version": "0.17.14",
          "license": "Apache-2.0 AND ISC"
        },
        {
          "name": "rustc_version",
          "version": "0.4.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "rustc-hash",
          "version": "2.1.3",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "rustix-linux-procfs",
          "version": "0.1.1",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "rustix",
          "version": "1.1.6",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "rustls-pki-types",
          "version": "1.16.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "rustls-webpki",
          "version": "0.103.17",
          "license": "ISC"
        },
        {
          "name": "rustls",
          "version": "0.23.46",
          "license": "Apache-2.0 OR ISC OR MIT"
        },
        {
          "name": "ryu",
          "version": "1.0.23",
          "license": "Apache-2.0 OR BSL-1.0"
        },
        {
          "name": "same-file",
          "version": "1.0.6",
          "license": "Unlicense/MIT"
        },
        {
          "name": "schemars_derive",
          "version": "0.8.22",
          "license": "MIT"
        },
        {
          "name": "schemars",
          "version": "0.8.22",
          "license": "MIT"
        },
        {
          "name": "schemars",
          "version": "0.9.0",
          "license": "MIT"
        },
        {
          "name": "schemars",
          "version": "1.2.3",
          "license": "MIT"
        },
        {
          "name": "scopeguard",
          "version": "1.2.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "selectors",
          "version": "0.41.0",
          "license": "MPL-2.0"
        },
        {
          "name": "semver",
          "version": "1.0.28",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_core",
          "version": "1.0.229",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_derive_internals",
          "version": "0.29.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_derive",
          "version": "1.0.229",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_json",
          "version": "1.0.154",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_path_to_error",
          "version": "0.1.20",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_repr",
          "version": "0.1.21",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_spanned",
          "version": "1.1.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_urlencoded",
          "version": "0.7.1",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "serde_with_macros",
          "version": "3.24.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_with",
          "version": "3.24.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde-untagged",
          "version": "0.1.9",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde",
          "version": "1.0.229",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serial2",
          "version": "0.2.39",
          "license": "BSD-2-Clause OR Apache-2.0"
        },
        {
          "name": "serialize-to-javascript-impl",
          "version": "0.1.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serialize-to-javascript",
          "version": "0.1.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "servo_arc",
          "version": "0.5.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "sha2",
          "version": "0.11.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "shell-words",
          "version": "1.1.1",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "shlex",
          "version": "2.0.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "signal-hook-registry",
          "version": "1.4.8",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "simd-adler32",
          "version": "0.3.10",
          "license": "MIT"
        },
        {
          "name": "siphasher",
          "version": "1.0.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "slab",
          "version": "0.4.12",
          "license": "MIT"
        },
        {
          "name": "smallvec",
          "version": "1.16.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "socket2",
          "version": "0.6.5",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "soup3-sys",
          "version": "0.9.0",
          "license": "MIT"
        },
        {
          "name": "soup3",
          "version": "0.9.0",
          "license": "MIT"
        },
        {
          "name": "stable_deref_trait",
          "version": "1.2.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "static_vcruntime",
          "version": "3.0.0",
          "license": "MIT OR Apache-2.0 OR Zlib"
        },
        {
          "name": "string_cache_codegen",
          "version": "0.11.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "string_cache",
          "version": "0.11.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "strsim",
          "version": "0.11.1",
          "license": "MIT"
        },
        {
          "name": "subtle",
          "version": "2.6.1",
          "license": "BSD-3-Clause"
        },
        {
          "name": "syn",
          "version": "2.0.119",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "syn",
          "version": "3.0.10",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "sync_wrapper",
          "version": "1.0.2",
          "license": "Apache-2.0"
        },
        {
          "name": "synstructure",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "system-deps",
          "version": "7.0.8",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "system-deps",
          "version": "9.0.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "tao",
          "version": "0.38.0",
          "license": "Apache-2.0"
        },
        {
          "name": "target-lexicon",
          "version": "0.13.5",
          "license": "Apache-2.0 WITH LLVM-exception"
        },
        {
          "name": "tauri-build",
          "version": "2.8.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-codegen",
          "version": "2.8.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-macros",
          "version": "2.8.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-plugin-notification",
          "version": "2.8.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-plugin",
          "version": "2.8.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-runtime-wry",
          "version": "2.13.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-runtime",
          "version": "2.13.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-utils",
          "version": "2.11.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-winres",
          "version": "0.3.7",
          "license": "MIT"
        },
        {
          "name": "tauri",
          "version": "2.13.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tempfile",
          "version": "3.27.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "tendril",
          "version": "0.5.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "thiserror-impl",
          "version": "1.0.69",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "thiserror-impl",
          "version": "2.0.21",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "thiserror",
          "version": "1.0.69",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "thiserror",
          "version": "2.0.21",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "time-core",
          "version": "0.1.9",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "time-macros",
          "version": "0.2.32",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "time",
          "version": "0.3.55",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "tinystr",
          "version": "0.8.5",
          "license": "Unicode-3.0"
        },
        {
          "name": "tinyvec",
          "version": "1.13.3",
          "license": "Zlib OR Apache-2.0 OR MIT"
        },
        {
          "name": "tokio-macros",
          "version": "2.7.2",
          "license": "MIT"
        },
        {
          "name": "tokio-rustls",
          "version": "0.26.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "tokio",
          "version": "1.54.1",
          "license": "MIT"
        },
        {
          "name": "toml_datetime",
          "version": "1.1.3+spec-1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "toml_edit",
          "version": "0.25.20+spec-1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "toml_parser",
          "version": "1.1.7+spec-1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "toml_writer",
          "version": "1.2.0+spec-1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "toml",
          "version": "1.2.0+spec-1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "tower-http",
          "version": "0.6.11",
          "license": "MIT"
        },
        {
          "name": "tower-layer",
          "version": "0.3.3",
          "license": "MIT"
        },
        {
          "name": "tower-service",
          "version": "0.3.3",
          "license": "MIT"
        },
        {
          "name": "tower",
          "version": "0.5.3",
          "license": "MIT"
        },
        {
          "name": "tracing-attributes",
          "version": "0.1.31",
          "license": "MIT"
        },
        {
          "name": "tracing-core",
          "version": "0.1.36",
          "license": "MIT"
        },
        {
          "name": "tracing",
          "version": "0.1.44",
          "license": "MIT"
        },
        {
          "name": "tray-icon",
          "version": "0.27.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "try-lock",
          "version": "0.2.5",
          "license": "MIT"
        },
        {
          "name": "typeid",
          "version": "1.0.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "typenum",
          "version": "1.20.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "unicode-ident",
          "version": "1.0.27",
          "license": "(MIT OR Apache-2.0) AND Unicode-3.0"
        },
        {
          "name": "untrusted",
          "version": "0.9.0",
          "license": "ISC"
        },
        {
          "name": "url",
          "version": "2.5.8",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "urlpattern",
          "version": "0.6.0",
          "license": "MIT"
        },
        {
          "name": "utf_types",
          "version": "1.0.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "utf8_iter",
          "version": "1.1.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "uuid",
          "version": "1.29.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "version_check",
          "version": "0.9.5",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "version-compare",
          "version": "0.2.1",
          "license": "MIT"
        },
        {
          "name": "walkdir",
          "version": "2.5.0",
          "license": "Unlicense/MIT"
        },
        {
          "name": "want",
          "version": "0.3.2",
          "license": "MIT"
        },
        {
          "name": "web_atoms",
          "version": "0.3.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "web-time",
          "version": "1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "webkit2gtk-sys",
          "version": "3.0.0",
          "license": "MIT"
        },
        {
          "name": "webkit2gtk",
          "version": "3.0.0",
          "license": "MIT"
        },
        {
          "name": "webpki-roots",
          "version": "1.0.12",
          "license": "CDLA-Permissive-2.0"
        },
        {
          "name": "winnow",
          "version": "1.0.5",
          "license": "MIT"
        },
        {
          "name": "writeable",
          "version": "0.6.4",
          "license": "Unicode-3.0"
        },
        {
          "name": "wry",
          "version": "0.58.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "x11-dl",
          "version": "2.21.0",
          "license": "MIT"
        },
        {
          "name": "x11",
          "version": "2.21.0",
          "license": "MIT"
        },
        {
          "name": "yoke-derive",
          "version": "0.8.4",
          "license": "Unicode-3.0"
        },
        {
          "name": "yoke",
          "version": "0.8.4",
          "license": "Unicode-3.0"
        },
        {
          "name": "zbus_macros",
          "version": "5.19.0",
          "license": "MIT"
        },
        {
          "name": "zbus_macros",
          "version": "6.6.0",
          "license": "MIT"
        },
        {
          "name": "zbus_names",
          "version": "4.3.5",
          "license": "MIT"
        },
        {
          "name": "zbus_utils",
          "version": "6.2.0",
          "license": "MIT"
        },
        {
          "name": "zbus",
          "version": "5.19.0",
          "license": "MIT"
        },
        {
          "name": "zbus",
          "version": "6.6.0",
          "license": "MIT"
        },
        {
          "name": "zcheapstr",
          "version": "1.4.0",
          "license": "MIT"
        },
        {
          "name": "zerofrom-derive",
          "version": "0.1.8",
          "license": "Unicode-3.0"
        },
        {
          "name": "zerofrom",
          "version": "0.1.8",
          "license": "Unicode-3.0"
        },
        {
          "name": "zeroize",
          "version": "1.9.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "zerotrie",
          "version": "0.2.5",
          "license": "Unicode-3.0"
        },
        {
          "name": "zerovec-derive",
          "version": "0.11.7",
          "license": "Unicode-3.0"
        },
        {
          "name": "zerovec",
          "version": "0.11.9",
          "license": "Unicode-3.0"
        },
        {
          "name": "zlib-rs",
          "version": "0.6.9",
          "license": "Zlib"
        },
        {
          "name": "zmij",
          "version": "1.0.23",
          "license": "MIT"
        },
        {
          "name": "zruntime",
          "version": "0.2.4",
          "license": "MIT"
        },
        {
          "name": "zvariant_derive",
          "version": "5.15.1",
          "license": "MIT"
        },
        {
          "name": "zvariant_utils",
          "version": "4.2.0",
          "license": "MIT"
        },
        {
          "name": "zvariant",
          "version": "5.15.1",
          "license": "MIT"
        }
      ],
      "x86_64-apple-darwin": [
        {
          "name": "adler2",
          "version": "2.0.1",
          "license": "0BSD OR MIT OR Apache-2.0"
        },
        {
          "name": "aho-corasick",
          "version": "1.1.5",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "alloc-no-stdlib",
          "version": "3.0.0",
          "license": "BSD-3-Clause"
        },
        {
          "name": "alloc-stdlib",
          "version": "0.3.0",
          "license": "BSD-3-Clause"
        },
        {
          "name": "ambient-authority",
          "version": "0.0.2",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "anyhow",
          "version": "1.0.104",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "atomic-waker",
          "version": "1.1.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "autocfg",
          "version": "1.5.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "axum-core",
          "version": "0.5.6",
          "license": "MIT"
        },
        {
          "name": "axum",
          "version": "0.8.9",
          "license": "MIT"
        },
        {
          "name": "base64",
          "version": "0.21.7",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "base64",
          "version": "0.22.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "base64",
          "version": "0.23.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "bit-set",
          "version": "0.11.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "bit-vec",
          "version": "0.10.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "bitflags",
          "version": "1.3.2",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "bitflags",
          "version": "2.13.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "blake2",
          "version": "0.10.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "block-buffer",
          "version": "0.10.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "block-buffer",
          "version": "0.12.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "block2",
          "version": "0.6.2",
          "license": "MIT"
        },
        {
          "name": "brotli-decompressor",
          "version": "6.2.0",
          "license": "BSD-3-Clause/MIT"
        },
        {
          "name": "brotli",
          "version": "9.1.1",
          "license": "BSD-3-Clause AND MIT"
        },
        {
          "name": "bs58",
          "version": "0.5.1",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "byteorder",
          "version": "1.5.0",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "bytes",
          "version": "1.12.2",
          "license": "MIT"
        },
        {
          "name": "camino",
          "version": "1.2.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "cap-fs-ext",
          "version": "4.0.3",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "cap-primitives",
          "version": "4.0.3",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "cap-std",
          "version": "4.0.3",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "cargo_metadata",
          "version": "0.23.1",
          "license": "MIT"
        },
        {
          "name": "cargo_toml",
          "version": "1.0.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "cargo-platform",
          "version": "0.3.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "cc",
          "version": "1.12.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "cfb",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "cfg_aliases",
          "version": "0.1.1",
          "license": "MIT"
        },
        {
          "name": "cfg_aliases",
          "version": "0.2.2",
          "license": "MIT"
        },
        {
          "name": "cfg-if",
          "version": "1.0.5",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "chacha20",
          "version": "0.10.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "chrono",
          "version": "0.4.45",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "const-oid",
          "version": "0.10.3",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "cookie",
          "version": "0.18.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "core-foundation-sys",
          "version": "0.8.7",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "core-foundation",
          "version": "0.10.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "core-graphics-types",
          "version": "0.2.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "core-graphics",
          "version": "0.25.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "cpufeatures",
          "version": "0.3.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "crc32fast",
          "version": "1.5.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "crossbeam-channel",
          "version": "0.5.17",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "crossbeam-utils",
          "version": "0.8.23",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "crossterm",
          "version": "0.29.0",
          "license": "MIT"
        },
        {
          "name": "crypto-common",
          "version": "0.1.7",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "crypto-common",
          "version": "0.2.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "cssparser-macros",
          "version": "0.7.1",
          "license": "MPL-2.0"
        },
        {
          "name": "cssparser",
          "version": "0.38.0",
          "license": "MPL-2.0"
        },
        {
          "name": "ctor",
          "version": "1.0.13",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "darling_core",
          "version": "0.24.1",
          "license": "MIT"
        },
        {
          "name": "darling_macro",
          "version": "0.24.1",
          "license": "MIT"
        },
        {
          "name": "darling",
          "version": "0.24.1",
          "license": "MIT"
        },
        {
          "name": "defmt-macros",
          "version": "1.2.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "defmt-parser",
          "version": "1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "defmt",
          "version": "1.2.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "deranged",
          "version": "0.5.9",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "derive_more-impl",
          "version": "2.1.1",
          "license": "MIT"
        },
        {
          "name": "derive_more",
          "version": "2.1.1",
          "license": "MIT"
        },
        {
          "name": "digest",
          "version": "0.10.7",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "digest",
          "version": "0.11.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "dirs-sys",
          "version": "0.5.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "dirs",
          "version": "7.0.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "dispatch2",
          "version": "0.3.1",
          "license": "Zlib OR Apache-2.0 OR MIT"
        },
        {
          "name": "displaydoc",
          "version": "0.2.7",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "document-features",
          "version": "0.2.12",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "dom_query",
          "version": "0.30.0",
          "license": "MIT"
        },
        {
          "name": "downcast-rs",
          "version": "1.2.1",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "dpi",
          "version": "0.1.2",
          "license": "Apache-2.0 AND MIT"
        },
        {
          "name": "dtoa-short",
          "version": "0.3.5",
          "license": "MPL-2.0"
        },
        {
          "name": "dtoa",
          "version": "1.0.11",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "dunce",
          "version": "1.0.5",
          "license": "CC0-1.0 OR MIT-0 OR Apache-2.0"
        },
        {
          "name": "dyn-clone",
          "version": "1.0.20",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "embed_plist",
          "version": "1.2.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "embed-resource",
          "version": "3.0.12",
          "license": "MIT"
        },
        {
          "name": "equivalent",
          "version": "1.0.3",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "erased-serde",
          "version": "0.4.11",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "errno",
          "version": "0.3.15",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "fastrand",
          "version": "2.5.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "fdeflate",
          "version": "0.3.7",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "filedescriptor",
          "version": "0.8.3",
          "license": "MIT"
        },
        {
          "name": "find-msvc-tools",
          "version": "0.1.16",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "flate2",
          "version": "1.1.11",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "fnv",
          "version": "1.0.7",
          "license": "Apache-2.0 / MIT"
        },
        {
          "name": "foldhash",
          "version": "0.2.0",
          "license": "Zlib"
        },
        {
          "name": "foreign-types-macros",
          "version": "0.2.4",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "foreign-types-shared",
          "version": "0.3.1",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "foreign-types",
          "version": "0.5.0",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "form_urlencoded",
          "version": "1.2.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "fs-set-times",
          "version": "0.20.3",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "futures-channel",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-core",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-io",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-macro",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-sink",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-task",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-util",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "generic-array",
          "version": "0.14.7",
          "license": "MIT"
        },
        {
          "name": "getrandom",
          "version": "0.2.17",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "getrandom",
          "version": "0.3.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "getrandom",
          "version": "0.4.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "glob",
          "version": "0.3.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "hashbrown",
          "version": "0.12.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "hashbrown",
          "version": "0.17.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "heck",
          "version": "0.5.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "hex",
          "version": "0.4.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "html5ever",
          "version": "0.40.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "http-body-util",
          "version": "0.1.5",
          "license": "MIT"
        },
        {
          "name": "http-body",
          "version": "1.1.0",
          "license": "MIT"
        },
        {
          "name": "http",
          "version": "1.5.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "httparse",
          "version": "1.10.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "httpdate",
          "version": "1.0.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "hybrid-array",
          "version": "0.4.15",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "hyper-rustls",
          "version": "0.27.10",
          "license": "Apache-2.0 OR ISC OR MIT"
        },
        {
          "name": "hyper-util",
          "version": "0.1.21",
          "license": "MIT"
        },
        {
          "name": "hyper",
          "version": "1.13.0",
          "license": "MIT"
        },
        {
          "name": "iana-time-zone",
          "version": "0.1.65",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "ico",
          "version": "0.6.0",
          "license": "MIT"
        },
        {
          "name": "icu_collections",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_locale_core",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_normalizer_data",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_normalizer",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_properties_data",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_properties",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_provider",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "ident_case",
          "version": "1.0.1",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "idna_adapter",
          "version": "1.2.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "idna",
          "version": "1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "indexmap",
          "version": "1.9.3",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "indexmap",
          "version": "2.14.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "infer",
          "version": "0.22.0",
          "license": "MIT"
        },
        {
          "name": "io-extras",
          "version": "0.19.0",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "io-lifetimes",
          "version": "2.0.4",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "io-lifetimes",
          "version": "3.0.1",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "ipnet",
          "version": "2.12.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "itoa",
          "version": "1.0.19",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "jiff-core",
          "version": "0.1.2",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "jiff",
          "version": "0.2.39",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "json-patch",
          "version": "5.0.0",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "jsonptr",
          "version": "0.8.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "keyboard-types",
          "version": "0.8.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "libc",
          "version": "0.2.191",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "litemap",
          "version": "0.8.3",
          "license": "Unicode-3.0"
        },
        {
          "name": "litrs",
          "version": "1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "lock_api",
          "version": "0.4.14",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "log",
          "version": "0.4.35",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "lru-slab",
          "version": "0.1.3",
          "license": "MIT OR Apache-2.0 OR Zlib"
        },
        {
          "name": "mac-notification-sys",
          "version": "0.6.15",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "markup5ever",
          "version": "0.40.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "matchit",
          "version": "0.8.4",
          "license": "MIT AND BSD-3-Clause"
        },
        {
          "name": "maybe-owned",
          "version": "0.3.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "memchr",
          "version": "2.8.3",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "mime",
          "version": "0.3.18",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "miniz_oxide",
          "version": "0.8.9",
          "license": "MIT OR Zlib OR Apache-2.0"
        },
        {
          "name": "miniz_oxide",
          "version": "0.9.1",
          "license": "MIT OR Zlib OR Apache-2.0"
        },
        {
          "name": "mio",
          "version": "1.2.5",
          "license": "MIT"
        },
        {
          "name": "muda",
          "version": "0.22.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "new_debug_unreachable",
          "version": "1.0.6",
          "license": "MIT"
        },
        {
          "name": "nix",
          "version": "0.28.0",
          "license": "MIT"
        },
        {
          "name": "notify-rust",
          "version": "4.19.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "num-conv",
          "version": "0.2.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "num-traits",
          "version": "0.2.19",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "objc2-app-kit",
          "version": "0.3.2",
          "license": "Zlib OR Apache-2.0 OR MIT"
        },
        {
          "name": "objc2-core-foundation",
          "version": "0.3.2",
          "license": "Zlib OR Apache-2.0 OR MIT"
        },
        {
          "name": "objc2-core-graphics",
          "version": "0.3.2",
          "license": "Zlib OR Apache-2.0 OR MIT"
        },
        {
          "name": "objc2-encode",
          "version": "4.1.0",
          "license": "MIT"
        },
        {
          "name": "objc2-exception-helper",
          "version": "0.1.1",
          "license": "Zlib OR Apache-2.0 OR MIT"
        },
        {
          "name": "objc2-foundation",
          "version": "0.3.2",
          "license": "MIT"
        },
        {
          "name": "objc2-io-surface",
          "version": "0.3.2",
          "license": "Zlib OR Apache-2.0 OR MIT"
        },
        {
          "name": "objc2-quartz-core",
          "version": "0.3.2",
          "license": "Zlib OR Apache-2.0 OR MIT"
        },
        {
          "name": "objc2-web-kit",
          "version": "0.3.2",
          "license": "Zlib OR Apache-2.0 OR MIT"
        },
        {
          "name": "objc2",
          "version": "0.6.5",
          "license": "MIT"
        },
        {
          "name": "once_cell",
          "version": "1.21.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "option-ext",
          "version": "0.2.0",
          "license": "MPL-2.0"
        },
        {
          "name": "parking_lot_core",
          "version": "0.9.12",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "parking_lot",
          "version": "0.12.5",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "percent-encoding",
          "version": "2.3.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "phf_codegen",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "phf_generator",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "phf_macros",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "phf_shared",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "phf",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "pin-project-lite",
          "version": "0.2.18",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "plist",
          "version": "1.10.3",
          "license": "MIT"
        },
        {
          "name": "png",
          "version": "0.18.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "portable-pty",
          "version": "0.9.0",
          "license": "MIT"
        },
        {
          "name": "potential_utf",
          "version": "0.1.6",
          "license": "Unicode-3.0"
        },
        {
          "name": "powerfmt",
          "version": "0.2.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "precomputed-hash",
          "version": "0.1.1",
          "license": "MIT"
        },
        {
          "name": "proc-macro2",
          "version": "1.0.107",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "quick-xml",
          "version": "0.42.0",
          "license": "MIT"
        },
        {
          "name": "quinn-proto",
          "version": "0.11.19",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "quinn-udp",
          "version": "0.5.16",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "quinn",
          "version": "0.11.12",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "quote",
          "version": "1.0.47",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "rand_core",
          "version": "0.10.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "rand_pcg",
          "version": "0.10.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "rand",
          "version": "0.10.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "raw-window-handle",
          "version": "0.6.2",
          "license": "MIT OR Apache-2.0 OR Zlib"
        },
        {
          "name": "ref-cast-impl",
          "version": "1.0.27",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "ref-cast",
          "version": "1.0.27",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "regex-automata",
          "version": "0.4.19",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "regex-syntax",
          "version": "0.8.12",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "regex",
          "version": "1.13.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "reqwest",
          "version": "0.12.28",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "ring",
          "version": "0.17.14",
          "license": "Apache-2.0 AND ISC"
        },
        {
          "name": "rustc_version",
          "version": "0.4.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "rustc-hash",
          "version": "2.1.3",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "rustix",
          "version": "1.1.6",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "rustls-pki-types",
          "version": "1.16.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "rustls-webpki",
          "version": "0.103.17",
          "license": "ISC"
        },
        {
          "name": "rustls",
          "version": "0.23.46",
          "license": "Apache-2.0 OR ISC OR MIT"
        },
        {
          "name": "ryu",
          "version": "1.0.23",
          "license": "Apache-2.0 OR BSL-1.0"
        },
        {
          "name": "same-file",
          "version": "1.0.6",
          "license": "Unlicense/MIT"
        },
        {
          "name": "schemars_derive",
          "version": "0.8.22",
          "license": "MIT"
        },
        {
          "name": "schemars",
          "version": "0.8.22",
          "license": "MIT"
        },
        {
          "name": "schemars",
          "version": "0.9.0",
          "license": "MIT"
        },
        {
          "name": "schemars",
          "version": "1.2.3",
          "license": "MIT"
        },
        {
          "name": "scopeguard",
          "version": "1.2.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "selectors",
          "version": "0.41.0",
          "license": "MPL-2.0"
        },
        {
          "name": "semver",
          "version": "1.0.28",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_core",
          "version": "1.0.229",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_derive_internals",
          "version": "0.29.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_derive",
          "version": "1.0.229",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_json",
          "version": "1.0.154",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_path_to_error",
          "version": "0.1.20",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_repr",
          "version": "0.1.21",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_spanned",
          "version": "1.1.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_urlencoded",
          "version": "0.7.1",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "serde_with_macros",
          "version": "3.24.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_with",
          "version": "3.24.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde-untagged",
          "version": "0.1.9",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde",
          "version": "1.0.229",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serial2",
          "version": "0.2.39",
          "license": "BSD-2-Clause OR Apache-2.0"
        },
        {
          "name": "serialize-to-javascript-impl",
          "version": "0.1.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serialize-to-javascript",
          "version": "0.1.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "servo_arc",
          "version": "0.5.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "sha2",
          "version": "0.11.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "shell-words",
          "version": "1.1.1",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "shlex",
          "version": "2.0.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "signal-hook-registry",
          "version": "1.4.8",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "simd-adler32",
          "version": "0.3.10",
          "license": "MIT"
        },
        {
          "name": "siphasher",
          "version": "1.0.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "slab",
          "version": "0.4.12",
          "license": "MIT"
        },
        {
          "name": "smallvec",
          "version": "1.16.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "socket2",
          "version": "0.6.5",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "stable_deref_trait",
          "version": "1.2.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "static_vcruntime",
          "version": "3.0.0",
          "license": "MIT OR Apache-2.0 OR Zlib"
        },
        {
          "name": "string_cache_codegen",
          "version": "0.11.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "string_cache",
          "version": "0.11.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "strsim",
          "version": "0.11.1",
          "license": "MIT"
        },
        {
          "name": "subtle",
          "version": "2.6.1",
          "license": "BSD-3-Clause"
        },
        {
          "name": "swift-rs",
          "version": "1.0.9",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "syn",
          "version": "2.0.119",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "syn",
          "version": "3.0.10",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "sync_wrapper",
          "version": "1.0.2",
          "license": "Apache-2.0"
        },
        {
          "name": "synstructure",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "tao",
          "version": "0.38.0",
          "license": "Apache-2.0"
        },
        {
          "name": "tauri-build",
          "version": "2.8.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-codegen",
          "version": "2.8.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-macros",
          "version": "2.8.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-plugin-notification",
          "version": "2.8.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-plugin",
          "version": "2.8.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-runtime-wry",
          "version": "2.13.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-runtime",
          "version": "2.13.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-utils",
          "version": "2.11.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-winres",
          "version": "0.3.7",
          "license": "MIT"
        },
        {
          "name": "tauri",
          "version": "2.13.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tempfile",
          "version": "3.27.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "tendril",
          "version": "0.5.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "thiserror-impl",
          "version": "1.0.69",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "thiserror-impl",
          "version": "2.0.21",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "thiserror",
          "version": "1.0.69",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "thiserror",
          "version": "2.0.21",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "time-core",
          "version": "0.1.9",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "time-macros",
          "version": "0.2.32",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "time",
          "version": "0.3.55",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "tinystr",
          "version": "0.8.5",
          "license": "Unicode-3.0"
        },
        {
          "name": "tinyvec",
          "version": "1.13.3",
          "license": "Zlib OR Apache-2.0 OR MIT"
        },
        {
          "name": "tokio-macros",
          "version": "2.7.2",
          "license": "MIT"
        },
        {
          "name": "tokio-rustls",
          "version": "0.26.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "tokio",
          "version": "1.54.1",
          "license": "MIT"
        },
        {
          "name": "toml_datetime",
          "version": "1.1.3+spec-1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "toml_parser",
          "version": "1.1.7+spec-1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "toml_writer",
          "version": "1.2.0+spec-1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "toml",
          "version": "1.2.0+spec-1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "tower-http",
          "version": "0.6.11",
          "license": "MIT"
        },
        {
          "name": "tower-layer",
          "version": "0.3.3",
          "license": "MIT"
        },
        {
          "name": "tower-service",
          "version": "0.3.3",
          "license": "MIT"
        },
        {
          "name": "tower",
          "version": "0.5.3",
          "license": "MIT"
        },
        {
          "name": "tracing-attributes",
          "version": "0.1.31",
          "license": "MIT"
        },
        {
          "name": "tracing-core",
          "version": "0.1.36",
          "license": "MIT"
        },
        {
          "name": "tracing",
          "version": "0.1.44",
          "license": "MIT"
        },
        {
          "name": "tray-icon",
          "version": "0.27.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "try-lock",
          "version": "0.2.5",
          "license": "MIT"
        },
        {
          "name": "typeid",
          "version": "1.0.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "typenum",
          "version": "1.20.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "unicode-ident",
          "version": "1.0.27",
          "license": "(MIT OR Apache-2.0) AND Unicode-3.0"
        },
        {
          "name": "untrusted",
          "version": "0.9.0",
          "license": "ISC"
        },
        {
          "name": "url",
          "version": "2.5.8",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "urlpattern",
          "version": "0.6.0",
          "license": "MIT"
        },
        {
          "name": "utf_types",
          "version": "1.0.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "utf8_iter",
          "version": "1.1.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "uuid",
          "version": "1.29.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "version_check",
          "version": "0.9.5",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "walkdir",
          "version": "2.5.0",
          "license": "Unlicense/MIT"
        },
        {
          "name": "want",
          "version": "0.3.2",
          "license": "MIT"
        },
        {
          "name": "web_atoms",
          "version": "0.3.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "web-time",
          "version": "1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "webpki-roots",
          "version": "1.0.12",
          "license": "CDLA-Permissive-2.0"
        },
        {
          "name": "window-vibrancy",
          "version": "0.8.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "winnow",
          "version": "1.0.5",
          "license": "MIT"
        },
        {
          "name": "writeable",
          "version": "0.6.4",
          "license": "Unicode-3.0"
        },
        {
          "name": "wry",
          "version": "0.58.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "yoke-derive",
          "version": "0.8.4",
          "license": "Unicode-3.0"
        },
        {
          "name": "yoke",
          "version": "0.8.4",
          "license": "Unicode-3.0"
        },
        {
          "name": "zerofrom-derive",
          "version": "0.1.8",
          "license": "Unicode-3.0"
        },
        {
          "name": "zerofrom",
          "version": "0.1.8",
          "license": "Unicode-3.0"
        },
        {
          "name": "zeroize",
          "version": "1.9.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "zerotrie",
          "version": "0.2.5",
          "license": "Unicode-3.0"
        },
        {
          "name": "zerovec-derive",
          "version": "0.11.7",
          "license": "Unicode-3.0"
        },
        {
          "name": "zerovec",
          "version": "0.11.9",
          "license": "Unicode-3.0"
        },
        {
          "name": "zlib-rs",
          "version": "0.6.9",
          "license": "Zlib"
        },
        {
          "name": "zmij",
          "version": "1.0.23",
          "license": "MIT"
        }
      ],
      "aarch64-apple-darwin": [
        {
          "name": "adler2",
          "version": "2.0.1",
          "license": "0BSD OR MIT OR Apache-2.0"
        },
        {
          "name": "aho-corasick",
          "version": "1.1.5",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "alloc-no-stdlib",
          "version": "3.0.0",
          "license": "BSD-3-Clause"
        },
        {
          "name": "alloc-stdlib",
          "version": "0.3.0",
          "license": "BSD-3-Clause"
        },
        {
          "name": "ambient-authority",
          "version": "0.0.2",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "anyhow",
          "version": "1.0.104",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "atomic-waker",
          "version": "1.1.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "autocfg",
          "version": "1.5.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "axum-core",
          "version": "0.5.6",
          "license": "MIT"
        },
        {
          "name": "axum",
          "version": "0.8.9",
          "license": "MIT"
        },
        {
          "name": "base64",
          "version": "0.21.7",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "base64",
          "version": "0.22.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "base64",
          "version": "0.23.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "bit-set",
          "version": "0.11.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "bit-vec",
          "version": "0.10.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "bitflags",
          "version": "1.3.2",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "bitflags",
          "version": "2.13.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "blake2",
          "version": "0.10.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "block-buffer",
          "version": "0.10.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "block-buffer",
          "version": "0.12.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "block2",
          "version": "0.6.2",
          "license": "MIT"
        },
        {
          "name": "brotli-decompressor",
          "version": "6.2.0",
          "license": "BSD-3-Clause/MIT"
        },
        {
          "name": "brotli",
          "version": "9.1.1",
          "license": "BSD-3-Clause AND MIT"
        },
        {
          "name": "bs58",
          "version": "0.5.1",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "byteorder",
          "version": "1.5.0",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "bytes",
          "version": "1.12.2",
          "license": "MIT"
        },
        {
          "name": "camino",
          "version": "1.2.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "cap-fs-ext",
          "version": "4.0.3",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "cap-primitives",
          "version": "4.0.3",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "cap-std",
          "version": "4.0.3",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "cargo_metadata",
          "version": "0.23.1",
          "license": "MIT"
        },
        {
          "name": "cargo_toml",
          "version": "1.0.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "cargo-platform",
          "version": "0.3.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "cc",
          "version": "1.12.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "cfb",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "cfg_aliases",
          "version": "0.1.1",
          "license": "MIT"
        },
        {
          "name": "cfg_aliases",
          "version": "0.2.2",
          "license": "MIT"
        },
        {
          "name": "cfg-if",
          "version": "1.0.5",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "chacha20",
          "version": "0.10.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "chrono",
          "version": "0.4.45",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "const-oid",
          "version": "0.10.3",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "cookie",
          "version": "0.18.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "core-foundation-sys",
          "version": "0.8.7",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "core-foundation",
          "version": "0.10.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "core-graphics-types",
          "version": "0.2.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "core-graphics",
          "version": "0.25.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "cpufeatures",
          "version": "0.3.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "crc32fast",
          "version": "1.5.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "crossbeam-channel",
          "version": "0.5.17",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "crossbeam-utils",
          "version": "0.8.23",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "crossterm",
          "version": "0.29.0",
          "license": "MIT"
        },
        {
          "name": "crypto-common",
          "version": "0.1.7",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "crypto-common",
          "version": "0.2.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "cssparser-macros",
          "version": "0.7.1",
          "license": "MPL-2.0"
        },
        {
          "name": "cssparser",
          "version": "0.38.0",
          "license": "MPL-2.0"
        },
        {
          "name": "ctor",
          "version": "1.0.13",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "darling_core",
          "version": "0.24.1",
          "license": "MIT"
        },
        {
          "name": "darling_macro",
          "version": "0.24.1",
          "license": "MIT"
        },
        {
          "name": "darling",
          "version": "0.24.1",
          "license": "MIT"
        },
        {
          "name": "defmt-macros",
          "version": "1.2.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "defmt-parser",
          "version": "1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "defmt",
          "version": "1.2.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "deranged",
          "version": "0.5.9",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "derive_more-impl",
          "version": "2.1.1",
          "license": "MIT"
        },
        {
          "name": "derive_more",
          "version": "2.1.1",
          "license": "MIT"
        },
        {
          "name": "digest",
          "version": "0.10.7",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "digest",
          "version": "0.11.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "dirs-sys",
          "version": "0.5.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "dirs",
          "version": "7.0.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "dispatch2",
          "version": "0.3.1",
          "license": "Zlib OR Apache-2.0 OR MIT"
        },
        {
          "name": "displaydoc",
          "version": "0.2.7",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "document-features",
          "version": "0.2.12",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "dom_query",
          "version": "0.30.0",
          "license": "MIT"
        },
        {
          "name": "downcast-rs",
          "version": "1.2.1",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "dpi",
          "version": "0.1.2",
          "license": "Apache-2.0 AND MIT"
        },
        {
          "name": "dtoa-short",
          "version": "0.3.5",
          "license": "MPL-2.0"
        },
        {
          "name": "dtoa",
          "version": "1.0.11",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "dunce",
          "version": "1.0.5",
          "license": "CC0-1.0 OR MIT-0 OR Apache-2.0"
        },
        {
          "name": "dyn-clone",
          "version": "1.0.20",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "embed_plist",
          "version": "1.2.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "embed-resource",
          "version": "3.0.12",
          "license": "MIT"
        },
        {
          "name": "equivalent",
          "version": "1.0.3",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "erased-serde",
          "version": "0.4.11",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "errno",
          "version": "0.3.15",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "fastrand",
          "version": "2.5.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "fdeflate",
          "version": "0.3.7",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "filedescriptor",
          "version": "0.8.3",
          "license": "MIT"
        },
        {
          "name": "find-msvc-tools",
          "version": "0.1.16",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "flate2",
          "version": "1.1.11",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "fnv",
          "version": "1.0.7",
          "license": "Apache-2.0 / MIT"
        },
        {
          "name": "foldhash",
          "version": "0.2.0",
          "license": "Zlib"
        },
        {
          "name": "foreign-types-macros",
          "version": "0.2.4",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "foreign-types-shared",
          "version": "0.3.1",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "foreign-types",
          "version": "0.5.0",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "form_urlencoded",
          "version": "1.2.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "fs-set-times",
          "version": "0.20.3",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "futures-channel",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-core",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-io",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-macro",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-sink",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-task",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-util",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "generic-array",
          "version": "0.14.7",
          "license": "MIT"
        },
        {
          "name": "getrandom",
          "version": "0.2.17",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "getrandom",
          "version": "0.3.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "getrandom",
          "version": "0.4.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "glob",
          "version": "0.3.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "hashbrown",
          "version": "0.12.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "hashbrown",
          "version": "0.17.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "heck",
          "version": "0.5.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "hex",
          "version": "0.4.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "html5ever",
          "version": "0.40.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "http-body-util",
          "version": "0.1.5",
          "license": "MIT"
        },
        {
          "name": "http-body",
          "version": "1.1.0",
          "license": "MIT"
        },
        {
          "name": "http",
          "version": "1.5.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "httparse",
          "version": "1.10.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "httpdate",
          "version": "1.0.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "hybrid-array",
          "version": "0.4.15",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "hyper-rustls",
          "version": "0.27.10",
          "license": "Apache-2.0 OR ISC OR MIT"
        },
        {
          "name": "hyper-util",
          "version": "0.1.21",
          "license": "MIT"
        },
        {
          "name": "hyper",
          "version": "1.13.0",
          "license": "MIT"
        },
        {
          "name": "iana-time-zone",
          "version": "0.1.65",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "ico",
          "version": "0.6.0",
          "license": "MIT"
        },
        {
          "name": "icu_collections",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_locale_core",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_normalizer_data",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_normalizer",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_properties_data",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_properties",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_provider",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "ident_case",
          "version": "1.0.1",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "idna_adapter",
          "version": "1.2.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "idna",
          "version": "1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "indexmap",
          "version": "1.9.3",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "indexmap",
          "version": "2.14.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "infer",
          "version": "0.22.0",
          "license": "MIT"
        },
        {
          "name": "io-extras",
          "version": "0.19.0",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "io-lifetimes",
          "version": "2.0.4",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "io-lifetimes",
          "version": "3.0.1",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "ipnet",
          "version": "2.12.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "itoa",
          "version": "1.0.19",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "jiff-core",
          "version": "0.1.2",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "jiff",
          "version": "0.2.39",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "json-patch",
          "version": "5.0.0",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "jsonptr",
          "version": "0.8.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "keyboard-types",
          "version": "0.8.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "libc",
          "version": "0.2.191",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "litemap",
          "version": "0.8.3",
          "license": "Unicode-3.0"
        },
        {
          "name": "litrs",
          "version": "1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "lock_api",
          "version": "0.4.14",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "log",
          "version": "0.4.35",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "lru-slab",
          "version": "0.1.3",
          "license": "MIT OR Apache-2.0 OR Zlib"
        },
        {
          "name": "mac-notification-sys",
          "version": "0.6.15",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "markup5ever",
          "version": "0.40.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "matchit",
          "version": "0.8.4",
          "license": "MIT AND BSD-3-Clause"
        },
        {
          "name": "maybe-owned",
          "version": "0.3.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "memchr",
          "version": "2.8.3",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "mime",
          "version": "0.3.18",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "miniz_oxide",
          "version": "0.8.9",
          "license": "MIT OR Zlib OR Apache-2.0"
        },
        {
          "name": "miniz_oxide",
          "version": "0.9.1",
          "license": "MIT OR Zlib OR Apache-2.0"
        },
        {
          "name": "mio",
          "version": "1.2.5",
          "license": "MIT"
        },
        {
          "name": "muda",
          "version": "0.22.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "new_debug_unreachable",
          "version": "1.0.6",
          "license": "MIT"
        },
        {
          "name": "nix",
          "version": "0.28.0",
          "license": "MIT"
        },
        {
          "name": "notify-rust",
          "version": "4.19.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "num-conv",
          "version": "0.2.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "num-traits",
          "version": "0.2.19",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "objc2-app-kit",
          "version": "0.3.2",
          "license": "Zlib OR Apache-2.0 OR MIT"
        },
        {
          "name": "objc2-core-foundation",
          "version": "0.3.2",
          "license": "Zlib OR Apache-2.0 OR MIT"
        },
        {
          "name": "objc2-core-graphics",
          "version": "0.3.2",
          "license": "Zlib OR Apache-2.0 OR MIT"
        },
        {
          "name": "objc2-encode",
          "version": "4.1.0",
          "license": "MIT"
        },
        {
          "name": "objc2-exception-helper",
          "version": "0.1.1",
          "license": "Zlib OR Apache-2.0 OR MIT"
        },
        {
          "name": "objc2-foundation",
          "version": "0.3.2",
          "license": "MIT"
        },
        {
          "name": "objc2-io-surface",
          "version": "0.3.2",
          "license": "Zlib OR Apache-2.0 OR MIT"
        },
        {
          "name": "objc2-quartz-core",
          "version": "0.3.2",
          "license": "Zlib OR Apache-2.0 OR MIT"
        },
        {
          "name": "objc2-web-kit",
          "version": "0.3.2",
          "license": "Zlib OR Apache-2.0 OR MIT"
        },
        {
          "name": "objc2",
          "version": "0.6.5",
          "license": "MIT"
        },
        {
          "name": "once_cell",
          "version": "1.21.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "option-ext",
          "version": "0.2.0",
          "license": "MPL-2.0"
        },
        {
          "name": "parking_lot_core",
          "version": "0.9.12",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "parking_lot",
          "version": "0.12.5",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "percent-encoding",
          "version": "2.3.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "phf_codegen",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "phf_generator",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "phf_macros",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "phf_shared",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "phf",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "pin-project-lite",
          "version": "0.2.18",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "plist",
          "version": "1.10.3",
          "license": "MIT"
        },
        {
          "name": "png",
          "version": "0.18.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "portable-pty",
          "version": "0.9.0",
          "license": "MIT"
        },
        {
          "name": "potential_utf",
          "version": "0.1.6",
          "license": "Unicode-3.0"
        },
        {
          "name": "powerfmt",
          "version": "0.2.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "precomputed-hash",
          "version": "0.1.1",
          "license": "MIT"
        },
        {
          "name": "proc-macro2",
          "version": "1.0.107",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "quick-xml",
          "version": "0.42.0",
          "license": "MIT"
        },
        {
          "name": "quinn-proto",
          "version": "0.11.19",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "quinn-udp",
          "version": "0.5.16",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "quinn",
          "version": "0.11.12",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "quote",
          "version": "1.0.47",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "rand_core",
          "version": "0.10.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "rand_pcg",
          "version": "0.10.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "rand",
          "version": "0.10.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "raw-window-handle",
          "version": "0.6.2",
          "license": "MIT OR Apache-2.0 OR Zlib"
        },
        {
          "name": "ref-cast-impl",
          "version": "1.0.27",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "ref-cast",
          "version": "1.0.27",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "regex-automata",
          "version": "0.4.19",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "regex-syntax",
          "version": "0.8.12",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "regex",
          "version": "1.13.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "reqwest",
          "version": "0.12.28",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "ring",
          "version": "0.17.14",
          "license": "Apache-2.0 AND ISC"
        },
        {
          "name": "rustc_version",
          "version": "0.4.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "rustc-hash",
          "version": "2.1.3",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "rustix",
          "version": "1.1.6",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "rustls-pki-types",
          "version": "1.16.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "rustls-webpki",
          "version": "0.103.17",
          "license": "ISC"
        },
        {
          "name": "rustls",
          "version": "0.23.46",
          "license": "Apache-2.0 OR ISC OR MIT"
        },
        {
          "name": "ryu",
          "version": "1.0.23",
          "license": "Apache-2.0 OR BSL-1.0"
        },
        {
          "name": "same-file",
          "version": "1.0.6",
          "license": "Unlicense/MIT"
        },
        {
          "name": "schemars_derive",
          "version": "0.8.22",
          "license": "MIT"
        },
        {
          "name": "schemars",
          "version": "0.8.22",
          "license": "MIT"
        },
        {
          "name": "schemars",
          "version": "0.9.0",
          "license": "MIT"
        },
        {
          "name": "schemars",
          "version": "1.2.3",
          "license": "MIT"
        },
        {
          "name": "scopeguard",
          "version": "1.2.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "selectors",
          "version": "0.41.0",
          "license": "MPL-2.0"
        },
        {
          "name": "semver",
          "version": "1.0.28",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_core",
          "version": "1.0.229",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_derive_internals",
          "version": "0.29.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_derive",
          "version": "1.0.229",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_json",
          "version": "1.0.154",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_path_to_error",
          "version": "0.1.20",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_repr",
          "version": "0.1.21",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_spanned",
          "version": "1.1.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_urlencoded",
          "version": "0.7.1",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "serde_with_macros",
          "version": "3.24.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_with",
          "version": "3.24.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde-untagged",
          "version": "0.1.9",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde",
          "version": "1.0.229",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serial2",
          "version": "0.2.39",
          "license": "BSD-2-Clause OR Apache-2.0"
        },
        {
          "name": "serialize-to-javascript-impl",
          "version": "0.1.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serialize-to-javascript",
          "version": "0.1.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "servo_arc",
          "version": "0.5.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "sha2",
          "version": "0.11.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "shell-words",
          "version": "1.1.1",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "shlex",
          "version": "2.0.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "signal-hook-registry",
          "version": "1.4.8",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "simd-adler32",
          "version": "0.3.10",
          "license": "MIT"
        },
        {
          "name": "siphasher",
          "version": "1.0.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "slab",
          "version": "0.4.12",
          "license": "MIT"
        },
        {
          "name": "smallvec",
          "version": "1.16.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "socket2",
          "version": "0.6.5",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "stable_deref_trait",
          "version": "1.2.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "static_vcruntime",
          "version": "3.0.0",
          "license": "MIT OR Apache-2.0 OR Zlib"
        },
        {
          "name": "string_cache_codegen",
          "version": "0.11.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "string_cache",
          "version": "0.11.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "strsim",
          "version": "0.11.1",
          "license": "MIT"
        },
        {
          "name": "subtle",
          "version": "2.6.1",
          "license": "BSD-3-Clause"
        },
        {
          "name": "swift-rs",
          "version": "1.0.9",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "syn",
          "version": "2.0.119",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "syn",
          "version": "3.0.10",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "sync_wrapper",
          "version": "1.0.2",
          "license": "Apache-2.0"
        },
        {
          "name": "synstructure",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "tao",
          "version": "0.38.0",
          "license": "Apache-2.0"
        },
        {
          "name": "tauri-build",
          "version": "2.8.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-codegen",
          "version": "2.8.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-macros",
          "version": "2.8.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-plugin-notification",
          "version": "2.8.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-plugin",
          "version": "2.8.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-runtime-wry",
          "version": "2.13.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-runtime",
          "version": "2.13.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-utils",
          "version": "2.11.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-winres",
          "version": "0.3.7",
          "license": "MIT"
        },
        {
          "name": "tauri",
          "version": "2.13.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tempfile",
          "version": "3.27.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "tendril",
          "version": "0.5.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "thiserror-impl",
          "version": "1.0.69",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "thiserror-impl",
          "version": "2.0.21",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "thiserror",
          "version": "1.0.69",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "thiserror",
          "version": "2.0.21",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "time-core",
          "version": "0.1.9",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "time-macros",
          "version": "0.2.32",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "time",
          "version": "0.3.55",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "tinystr",
          "version": "0.8.5",
          "license": "Unicode-3.0"
        },
        {
          "name": "tinyvec",
          "version": "1.13.3",
          "license": "Zlib OR Apache-2.0 OR MIT"
        },
        {
          "name": "tokio-macros",
          "version": "2.7.2",
          "license": "MIT"
        },
        {
          "name": "tokio-rustls",
          "version": "0.26.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "tokio",
          "version": "1.54.1",
          "license": "MIT"
        },
        {
          "name": "toml_datetime",
          "version": "1.1.3+spec-1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "toml_parser",
          "version": "1.1.7+spec-1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "toml_writer",
          "version": "1.2.0+spec-1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "toml",
          "version": "1.2.0+spec-1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "tower-http",
          "version": "0.6.11",
          "license": "MIT"
        },
        {
          "name": "tower-layer",
          "version": "0.3.3",
          "license": "MIT"
        },
        {
          "name": "tower-service",
          "version": "0.3.3",
          "license": "MIT"
        },
        {
          "name": "tower",
          "version": "0.5.3",
          "license": "MIT"
        },
        {
          "name": "tracing-attributes",
          "version": "0.1.31",
          "license": "MIT"
        },
        {
          "name": "tracing-core",
          "version": "0.1.36",
          "license": "MIT"
        },
        {
          "name": "tracing",
          "version": "0.1.44",
          "license": "MIT"
        },
        {
          "name": "tray-icon",
          "version": "0.27.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "try-lock",
          "version": "0.2.5",
          "license": "MIT"
        },
        {
          "name": "typeid",
          "version": "1.0.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "typenum",
          "version": "1.20.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "unicode-ident",
          "version": "1.0.27",
          "license": "(MIT OR Apache-2.0) AND Unicode-3.0"
        },
        {
          "name": "untrusted",
          "version": "0.9.0",
          "license": "ISC"
        },
        {
          "name": "url",
          "version": "2.5.8",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "urlpattern",
          "version": "0.6.0",
          "license": "MIT"
        },
        {
          "name": "utf_types",
          "version": "1.0.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "utf8_iter",
          "version": "1.1.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "uuid",
          "version": "1.29.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "version_check",
          "version": "0.9.5",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "walkdir",
          "version": "2.5.0",
          "license": "Unlicense/MIT"
        },
        {
          "name": "want",
          "version": "0.3.2",
          "license": "MIT"
        },
        {
          "name": "web_atoms",
          "version": "0.3.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "web-time",
          "version": "1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "webpki-roots",
          "version": "1.0.12",
          "license": "CDLA-Permissive-2.0"
        },
        {
          "name": "window-vibrancy",
          "version": "0.8.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "winnow",
          "version": "1.0.5",
          "license": "MIT"
        },
        {
          "name": "writeable",
          "version": "0.6.4",
          "license": "Unicode-3.0"
        },
        {
          "name": "wry",
          "version": "0.58.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "yoke-derive",
          "version": "0.8.4",
          "license": "Unicode-3.0"
        },
        {
          "name": "yoke",
          "version": "0.8.4",
          "license": "Unicode-3.0"
        },
        {
          "name": "zerofrom-derive",
          "version": "0.1.8",
          "license": "Unicode-3.0"
        },
        {
          "name": "zerofrom",
          "version": "0.1.8",
          "license": "Unicode-3.0"
        },
        {
          "name": "zeroize",
          "version": "1.9.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "zerotrie",
          "version": "0.2.5",
          "license": "Unicode-3.0"
        },
        {
          "name": "zerovec-derive",
          "version": "0.11.7",
          "license": "Unicode-3.0"
        },
        {
          "name": "zerovec",
          "version": "0.11.9",
          "license": "Unicode-3.0"
        },
        {
          "name": "zlib-rs",
          "version": "0.6.9",
          "license": "Zlib"
        },
        {
          "name": "zmij",
          "version": "1.0.23",
          "license": "MIT"
        }
      ],
      "x86_64-pc-windows-msvc": [
        {
          "name": "adler2",
          "version": "2.0.1",
          "license": "0BSD OR MIT OR Apache-2.0"
        },
        {
          "name": "aho-corasick",
          "version": "1.1.5",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "alloc-no-stdlib",
          "version": "3.0.0",
          "license": "BSD-3-Clause"
        },
        {
          "name": "alloc-stdlib",
          "version": "0.3.0",
          "license": "BSD-3-Clause"
        },
        {
          "name": "ambient-authority",
          "version": "0.0.2",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "anyhow",
          "version": "1.0.104",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "atomic-waker",
          "version": "1.1.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "autocfg",
          "version": "1.5.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "axum-core",
          "version": "0.5.6",
          "license": "MIT"
        },
        {
          "name": "axum",
          "version": "0.8.9",
          "license": "MIT"
        },
        {
          "name": "base64",
          "version": "0.22.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "base64",
          "version": "0.23.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "bit-set",
          "version": "0.11.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "bit-vec",
          "version": "0.10.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "bitflags",
          "version": "1.3.2",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "bitflags",
          "version": "2.13.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "blake2",
          "version": "0.10.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "block-buffer",
          "version": "0.10.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "block-buffer",
          "version": "0.12.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "brotli-decompressor",
          "version": "6.2.0",
          "license": "BSD-3-Clause/MIT"
        },
        {
          "name": "brotli",
          "version": "9.1.1",
          "license": "BSD-3-Clause AND MIT"
        },
        {
          "name": "bs58",
          "version": "0.5.1",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "byteorder",
          "version": "1.5.0",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "bytes",
          "version": "1.12.2",
          "license": "MIT"
        },
        {
          "name": "camino",
          "version": "1.2.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "cap-fs-ext",
          "version": "4.0.3",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "cap-primitives",
          "version": "4.0.3",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "cap-std",
          "version": "4.0.3",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "cargo_metadata",
          "version": "0.23.1",
          "license": "MIT"
        },
        {
          "name": "cargo_toml",
          "version": "1.0.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "cargo-platform",
          "version": "0.3.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "cc",
          "version": "1.12.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "cfb",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "cfg_aliases",
          "version": "0.1.1",
          "license": "MIT"
        },
        {
          "name": "cfg_aliases",
          "version": "0.2.2",
          "license": "MIT"
        },
        {
          "name": "cfg-if",
          "version": "1.0.5",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "chacha20",
          "version": "0.10.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "chrono",
          "version": "0.4.45",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "const-oid",
          "version": "0.10.3",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "cookie",
          "version": "0.18.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "cpufeatures",
          "version": "0.3.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "crc32fast",
          "version": "1.5.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "crossbeam-channel",
          "version": "0.5.17",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "crossbeam-utils",
          "version": "0.8.23",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "crossterm_winapi",
          "version": "0.9.1",
          "license": "MIT"
        },
        {
          "name": "crossterm",
          "version": "0.29.0",
          "license": "MIT"
        },
        {
          "name": "crypto-common",
          "version": "0.1.7",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "crypto-common",
          "version": "0.2.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "cssparser-macros",
          "version": "0.7.1",
          "license": "MPL-2.0"
        },
        {
          "name": "cssparser",
          "version": "0.38.0",
          "license": "MPL-2.0"
        },
        {
          "name": "ctor",
          "version": "1.0.13",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "darling_core",
          "version": "0.24.1",
          "license": "MIT"
        },
        {
          "name": "darling_macro",
          "version": "0.24.1",
          "license": "MIT"
        },
        {
          "name": "darling",
          "version": "0.24.1",
          "license": "MIT"
        },
        {
          "name": "defmt-macros",
          "version": "1.2.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "defmt-parser",
          "version": "1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "defmt",
          "version": "1.2.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "deranged",
          "version": "0.5.9",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "derive_more-impl",
          "version": "2.1.1",
          "license": "MIT"
        },
        {
          "name": "derive_more",
          "version": "2.1.1",
          "license": "MIT"
        },
        {
          "name": "digest",
          "version": "0.10.7",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "digest",
          "version": "0.11.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "dirs-sys",
          "version": "0.5.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "dirs",
          "version": "7.0.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "displaydoc",
          "version": "0.2.7",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "document-features",
          "version": "0.2.12",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "dom_query",
          "version": "0.30.0",
          "license": "MIT"
        },
        {
          "name": "downcast-rs",
          "version": "1.2.1",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "dpi",
          "version": "0.1.2",
          "license": "Apache-2.0 AND MIT"
        },
        {
          "name": "dtoa-short",
          "version": "0.3.5",
          "license": "MPL-2.0"
        },
        {
          "name": "dtoa",
          "version": "1.0.11",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "dunce",
          "version": "1.0.5",
          "license": "CC0-1.0 OR MIT-0 OR Apache-2.0"
        },
        {
          "name": "dyn-clone",
          "version": "1.0.20",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "embed-resource",
          "version": "3.0.12",
          "license": "MIT"
        },
        {
          "name": "equivalent",
          "version": "1.0.3",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "erased-serde",
          "version": "0.4.11",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "fastrand",
          "version": "2.5.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "fdeflate",
          "version": "0.3.7",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "filedescriptor",
          "version": "0.8.3",
          "license": "MIT"
        },
        {
          "name": "find-msvc-tools",
          "version": "0.1.16",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "flate2",
          "version": "1.1.11",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "fnv",
          "version": "1.0.7",
          "license": "Apache-2.0 / MIT"
        },
        {
          "name": "foldhash",
          "version": "0.2.0",
          "license": "Zlib"
        },
        {
          "name": "form_urlencoded",
          "version": "1.2.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "fs-set-times",
          "version": "0.20.3",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "futures-channel",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-core",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-io",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-macro",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-sink",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-task",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-util",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "generic-array",
          "version": "0.14.7",
          "license": "MIT"
        },
        {
          "name": "getrandom",
          "version": "0.2.17",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "getrandom",
          "version": "0.3.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "getrandom",
          "version": "0.4.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "glob",
          "version": "0.3.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "hashbrown",
          "version": "0.12.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "hashbrown",
          "version": "0.17.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "heck",
          "version": "0.5.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "hex",
          "version": "0.4.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "html5ever",
          "version": "0.40.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "http-body-util",
          "version": "0.1.5",
          "license": "MIT"
        },
        {
          "name": "http-body",
          "version": "1.1.0",
          "license": "MIT"
        },
        {
          "name": "http",
          "version": "1.5.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "httparse",
          "version": "1.10.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "httpdate",
          "version": "1.0.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "hybrid-array",
          "version": "0.4.15",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "hyper-rustls",
          "version": "0.27.10",
          "license": "Apache-2.0 OR ISC OR MIT"
        },
        {
          "name": "hyper-util",
          "version": "0.1.21",
          "license": "MIT"
        },
        {
          "name": "hyper",
          "version": "1.13.0",
          "license": "MIT"
        },
        {
          "name": "ico",
          "version": "0.6.0",
          "license": "MIT"
        },
        {
          "name": "icu_collections",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_locale_core",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_normalizer_data",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_normalizer",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_properties_data",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_properties",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_provider",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "ident_case",
          "version": "1.0.1",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "idna_adapter",
          "version": "1.2.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "idna",
          "version": "1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "indexmap",
          "version": "1.9.3",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "indexmap",
          "version": "2.14.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "infer",
          "version": "0.22.0",
          "license": "MIT"
        },
        {
          "name": "io-extras",
          "version": "0.19.0",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "io-lifetimes",
          "version": "2.0.4",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "io-lifetimes",
          "version": "3.0.1",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "ipnet",
          "version": "2.12.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "itoa",
          "version": "1.0.19",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "jiff-core",
          "version": "0.1.2",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "jiff-tzdb-platform",
          "version": "0.1.3",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "jiff-tzdb",
          "version": "0.1.10",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "jiff",
          "version": "0.2.39",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "json-patch",
          "version": "5.0.0",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "jsonptr",
          "version": "0.8.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "keyboard-types",
          "version": "0.8.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "lazy_static",
          "version": "1.5.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "libc",
          "version": "0.2.191",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "litemap",
          "version": "0.8.3",
          "license": "Unicode-3.0"
        },
        {
          "name": "litrs",
          "version": "1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "lock_api",
          "version": "0.4.14",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "log",
          "version": "0.4.35",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "lru-slab",
          "version": "0.1.3",
          "license": "MIT OR Apache-2.0 OR Zlib"
        },
        {
          "name": "markup5ever",
          "version": "0.40.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "matchit",
          "version": "0.8.4",
          "license": "MIT AND BSD-3-Clause"
        },
        {
          "name": "maybe-owned",
          "version": "0.3.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "memchr",
          "version": "2.8.3",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "mime",
          "version": "0.3.18",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "miniz_oxide",
          "version": "0.8.9",
          "license": "MIT OR Zlib OR Apache-2.0"
        },
        {
          "name": "miniz_oxide",
          "version": "0.9.1",
          "license": "MIT OR Zlib OR Apache-2.0"
        },
        {
          "name": "mio",
          "version": "1.2.5",
          "license": "MIT"
        },
        {
          "name": "muda",
          "version": "0.22.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "new_debug_unreachable",
          "version": "1.0.6",
          "license": "MIT"
        },
        {
          "name": "nix",
          "version": "0.28.0",
          "license": "MIT"
        },
        {
          "name": "notify-rust",
          "version": "4.19.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "num-conv",
          "version": "0.2.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "num-traits",
          "version": "0.2.19",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "once_cell",
          "version": "1.21.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "option-ext",
          "version": "0.2.0",
          "license": "MPL-2.0"
        },
        {
          "name": "parking_lot_core",
          "version": "0.9.12",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "parking_lot",
          "version": "0.12.5",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "percent-encoding",
          "version": "2.3.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "phf_codegen",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "phf_generator",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "phf_macros",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "phf_shared",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "phf",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "pin-project-lite",
          "version": "0.2.18",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "plist",
          "version": "1.10.3",
          "license": "MIT"
        },
        {
          "name": "png",
          "version": "0.18.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "portable-pty",
          "version": "0.9.0",
          "license": "MIT"
        },
        {
          "name": "potential_utf",
          "version": "0.1.6",
          "license": "Unicode-3.0"
        },
        {
          "name": "powerfmt",
          "version": "0.2.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "precomputed-hash",
          "version": "0.1.1",
          "license": "MIT"
        },
        {
          "name": "proc-macro2",
          "version": "1.0.107",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "quick-xml",
          "version": "0.42.0",
          "license": "MIT"
        },
        {
          "name": "quinn-proto",
          "version": "0.11.19",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "quinn-udp",
          "version": "0.5.16",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "quinn",
          "version": "0.11.12",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "quote",
          "version": "1.0.47",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "rand_core",
          "version": "0.10.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "rand_pcg",
          "version": "0.10.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "rand",
          "version": "0.10.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "raw-window-handle",
          "version": "0.6.2",
          "license": "MIT OR Apache-2.0 OR Zlib"
        },
        {
          "name": "ref-cast-impl",
          "version": "1.0.27",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "ref-cast",
          "version": "1.0.27",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "regex-automata",
          "version": "0.4.19",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "regex-syntax",
          "version": "0.8.12",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "regex",
          "version": "1.13.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "reqwest",
          "version": "0.12.28",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "ring",
          "version": "0.17.14",
          "license": "Apache-2.0 AND ISC"
        },
        {
          "name": "rustc_version",
          "version": "0.4.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "rustc-hash",
          "version": "2.1.3",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "rustls-pki-types",
          "version": "1.16.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "rustls-webpki",
          "version": "0.103.17",
          "license": "ISC"
        },
        {
          "name": "rustls",
          "version": "0.23.46",
          "license": "Apache-2.0 OR ISC OR MIT"
        },
        {
          "name": "ryu",
          "version": "1.0.23",
          "license": "Apache-2.0 OR BSL-1.0"
        },
        {
          "name": "same-file",
          "version": "1.0.6",
          "license": "Unlicense/MIT"
        },
        {
          "name": "schemars_derive",
          "version": "0.8.22",
          "license": "MIT"
        },
        {
          "name": "schemars",
          "version": "0.8.22",
          "license": "MIT"
        },
        {
          "name": "schemars",
          "version": "0.9.0",
          "license": "MIT"
        },
        {
          "name": "schemars",
          "version": "1.2.3",
          "license": "MIT"
        },
        {
          "name": "scopeguard",
          "version": "1.2.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "selectors",
          "version": "0.41.0",
          "license": "MPL-2.0"
        },
        {
          "name": "semver",
          "version": "1.0.28",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_core",
          "version": "1.0.229",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_derive_internals",
          "version": "0.29.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_derive",
          "version": "1.0.229",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_json",
          "version": "1.0.154",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_path_to_error",
          "version": "0.1.20",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_repr",
          "version": "0.1.21",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_spanned",
          "version": "1.1.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_urlencoded",
          "version": "0.7.1",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "serde_with_macros",
          "version": "3.24.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_with",
          "version": "3.24.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde-untagged",
          "version": "0.1.9",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde",
          "version": "1.0.229",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serial2",
          "version": "0.2.39",
          "license": "BSD-2-Clause OR Apache-2.0"
        },
        {
          "name": "serialize-to-javascript-impl",
          "version": "0.1.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serialize-to-javascript",
          "version": "0.1.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "servo_arc",
          "version": "0.5.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "sha2",
          "version": "0.11.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "shared_library",
          "version": "0.1.9",
          "license": "Apache-2.0/MIT"
        },
        {
          "name": "shell-words",
          "version": "1.1.1",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "shlex",
          "version": "2.0.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "simd-adler32",
          "version": "0.3.10",
          "license": "MIT"
        },
        {
          "name": "siphasher",
          "version": "1.0.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "slab",
          "version": "0.4.12",
          "license": "MIT"
        },
        {
          "name": "smallvec",
          "version": "1.16.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "socket2",
          "version": "0.6.5",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "softbuffer",
          "version": "0.4.8",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "stable_deref_trait",
          "version": "1.2.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "static_vcruntime",
          "version": "3.0.0",
          "license": "MIT OR Apache-2.0 OR Zlib"
        },
        {
          "name": "string_cache_codegen",
          "version": "0.11.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "string_cache",
          "version": "0.11.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "strsim",
          "version": "0.11.1",
          "license": "MIT"
        },
        {
          "name": "subtle",
          "version": "2.6.1",
          "license": "BSD-3-Clause"
        },
        {
          "name": "syn",
          "version": "2.0.119",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "syn",
          "version": "3.0.10",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "sync_wrapper",
          "version": "1.0.2",
          "license": "Apache-2.0"
        },
        {
          "name": "synstructure",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "tao",
          "version": "0.38.0",
          "license": "Apache-2.0"
        },
        {
          "name": "tauri-build",
          "version": "2.8.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-codegen",
          "version": "2.8.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-macros",
          "version": "2.8.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-plugin-notification",
          "version": "2.8.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-plugin",
          "version": "2.8.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-runtime-wry",
          "version": "2.13.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-runtime",
          "version": "2.13.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-utils",
          "version": "2.11.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-winres",
          "version": "0.3.7",
          "license": "MIT"
        },
        {
          "name": "tauri-winrt-notification",
          "version": "0.8.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "tauri",
          "version": "2.13.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tempfile",
          "version": "3.27.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "tendril",
          "version": "0.5.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "thiserror-impl",
          "version": "1.0.69",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "thiserror-impl",
          "version": "2.0.21",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "thiserror",
          "version": "1.0.69",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "thiserror",
          "version": "2.0.21",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "time-core",
          "version": "0.1.9",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "time-macros",
          "version": "0.2.32",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "time",
          "version": "0.3.55",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "tinystr",
          "version": "0.8.5",
          "license": "Unicode-3.0"
        },
        {
          "name": "tinyvec",
          "version": "1.13.3",
          "license": "Zlib OR Apache-2.0 OR MIT"
        },
        {
          "name": "tokio-macros",
          "version": "2.7.2",
          "license": "MIT"
        },
        {
          "name": "tokio-rustls",
          "version": "0.26.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "tokio",
          "version": "1.54.1",
          "license": "MIT"
        },
        {
          "name": "toml_datetime",
          "version": "1.1.3+spec-1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "toml_parser",
          "version": "1.1.7+spec-1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "toml_writer",
          "version": "1.2.0+spec-1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "toml",
          "version": "1.2.0+spec-1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "tower-http",
          "version": "0.6.11",
          "license": "MIT"
        },
        {
          "name": "tower-layer",
          "version": "0.3.3",
          "license": "MIT"
        },
        {
          "name": "tower-service",
          "version": "0.3.3",
          "license": "MIT"
        },
        {
          "name": "tower",
          "version": "0.5.3",
          "license": "MIT"
        },
        {
          "name": "tracing-attributes",
          "version": "0.1.31",
          "license": "MIT"
        },
        {
          "name": "tracing-core",
          "version": "0.1.36",
          "license": "MIT"
        },
        {
          "name": "tracing",
          "version": "0.1.44",
          "license": "MIT"
        },
        {
          "name": "tray-icon",
          "version": "0.27.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "try-lock",
          "version": "0.2.5",
          "license": "MIT"
        },
        {
          "name": "typeid",
          "version": "1.0.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "typenum",
          "version": "1.20.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "unicode-ident",
          "version": "1.0.27",
          "license": "(MIT OR Apache-2.0) AND Unicode-3.0"
        },
        {
          "name": "unicode-segmentation",
          "version": "1.13.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "untrusted",
          "version": "0.9.0",
          "license": "ISC"
        },
        {
          "name": "url",
          "version": "2.5.8",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "urlpattern",
          "version": "0.6.0",
          "license": "MIT"
        },
        {
          "name": "utf_types",
          "version": "1.0.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "utf8_iter",
          "version": "1.1.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "uuid",
          "version": "1.29.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "version_check",
          "version": "0.9.5",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "vswhom-sys",
          "version": "0.1.3",
          "license": "MIT"
        },
        {
          "name": "vswhom",
          "version": "0.1.0",
          "license": "MIT"
        },
        {
          "name": "walkdir",
          "version": "2.5.0",
          "license": "Unlicense/MIT"
        },
        {
          "name": "want",
          "version": "0.3.2",
          "license": "MIT"
        },
        {
          "name": "web_atoms",
          "version": "0.3.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "web-time",
          "version": "1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "webpki-roots",
          "version": "1.0.12",
          "license": "CDLA-Permissive-2.0"
        },
        {
          "name": "webview2-com-macros",
          "version": "0.8.1",
          "license": "MIT"
        },
        {
          "name": "webview2-com-sys",
          "version": "0.39.1",
          "license": "MIT"
        },
        {
          "name": "webview2-com",
          "version": "0.39.1",
          "license": "MIT"
        },
        {
          "name": "winapi-util",
          "version": "0.1.11",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "winapi",
          "version": "0.3.9",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "window-vibrancy",
          "version": "0.8.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "windows_x86_64_msvc",
          "version": "0.52.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-collections",
          "version": "0.3.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-core",
          "version": "0.62.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-future",
          "version": "0.3.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-implement",
          "version": "0.60.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-interface",
          "version": "0.59.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-link",
          "version": "0.2.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-numerics",
          "version": "0.3.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-result",
          "version": "0.4.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-strings",
          "version": "0.5.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-sys",
          "version": "0.52.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-sys",
          "version": "0.61.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-targets",
          "version": "0.52.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-threading",
          "version": "0.2.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-version",
          "version": "0.1.7",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows",
          "version": "0.62.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "winnow",
          "version": "1.0.5",
          "license": "MIT"
        },
        {
          "name": "winreg",
          "version": "0.10.1",
          "license": "MIT"
        },
        {
          "name": "winreg",
          "version": "0.56.0",
          "license": "MIT"
        },
        {
          "name": "winx",
          "version": "0.36.4",
          "license": "Apache-2.0 WITH LLVM-exception"
        },
        {
          "name": "writeable",
          "version": "0.6.4",
          "license": "Unicode-3.0"
        },
        {
          "name": "wry",
          "version": "0.58.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "yoke-derive",
          "version": "0.8.4",
          "license": "Unicode-3.0"
        },
        {
          "name": "yoke",
          "version": "0.8.4",
          "license": "Unicode-3.0"
        },
        {
          "name": "zerofrom-derive",
          "version": "0.1.8",
          "license": "Unicode-3.0"
        },
        {
          "name": "zerofrom",
          "version": "0.1.8",
          "license": "Unicode-3.0"
        },
        {
          "name": "zeroize",
          "version": "1.9.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "zerotrie",
          "version": "0.2.5",
          "license": "Unicode-3.0"
        },
        {
          "name": "zerovec-derive",
          "version": "0.11.7",
          "license": "Unicode-3.0"
        },
        {
          "name": "zerovec",
          "version": "0.11.9",
          "license": "Unicode-3.0"
        },
        {
          "name": "zlib-rs",
          "version": "0.6.9",
          "license": "Zlib"
        },
        {
          "name": "zmij",
          "version": "1.0.23",
          "license": "MIT"
        }
      ],
      "x86_64-pc-windows-gnu": [
        {
          "name": "adler2",
          "version": "2.0.1",
          "license": "0BSD OR MIT OR Apache-2.0"
        },
        {
          "name": "aho-corasick",
          "version": "1.1.5",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "alloc-no-stdlib",
          "version": "3.0.0",
          "license": "BSD-3-Clause"
        },
        {
          "name": "alloc-stdlib",
          "version": "0.3.0",
          "license": "BSD-3-Clause"
        },
        {
          "name": "ambient-authority",
          "version": "0.0.2",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "anyhow",
          "version": "1.0.104",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "atomic-waker",
          "version": "1.1.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "autocfg",
          "version": "1.5.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "axum-core",
          "version": "0.5.6",
          "license": "MIT"
        },
        {
          "name": "axum",
          "version": "0.8.9",
          "license": "MIT"
        },
        {
          "name": "base64",
          "version": "0.22.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "base64",
          "version": "0.23.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "bit-set",
          "version": "0.11.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "bit-vec",
          "version": "0.10.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "bitflags",
          "version": "1.3.2",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "bitflags",
          "version": "2.13.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "blake2",
          "version": "0.10.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "block-buffer",
          "version": "0.10.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "block-buffer",
          "version": "0.12.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "brotli-decompressor",
          "version": "6.2.0",
          "license": "BSD-3-Clause/MIT"
        },
        {
          "name": "brotli",
          "version": "9.1.1",
          "license": "BSD-3-Clause AND MIT"
        },
        {
          "name": "bs58",
          "version": "0.5.1",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "byteorder",
          "version": "1.5.0",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "bytes",
          "version": "1.12.2",
          "license": "MIT"
        },
        {
          "name": "camino",
          "version": "1.2.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "cap-fs-ext",
          "version": "4.0.3",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "cap-primitives",
          "version": "4.0.3",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "cap-std",
          "version": "4.0.3",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "cargo_metadata",
          "version": "0.23.1",
          "license": "MIT"
        },
        {
          "name": "cargo_toml",
          "version": "1.0.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "cargo-platform",
          "version": "0.3.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "cc",
          "version": "1.12.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "cfb",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "cfg_aliases",
          "version": "0.1.1",
          "license": "MIT"
        },
        {
          "name": "cfg_aliases",
          "version": "0.2.2",
          "license": "MIT"
        },
        {
          "name": "cfg-if",
          "version": "1.0.5",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "chacha20",
          "version": "0.10.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "chrono",
          "version": "0.4.45",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "const-oid",
          "version": "0.10.3",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "cookie",
          "version": "0.18.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "cpufeatures",
          "version": "0.3.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "crc32fast",
          "version": "1.5.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "crossbeam-channel",
          "version": "0.5.17",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "crossbeam-utils",
          "version": "0.8.23",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "crossterm_winapi",
          "version": "0.9.1",
          "license": "MIT"
        },
        {
          "name": "crossterm",
          "version": "0.29.0",
          "license": "MIT"
        },
        {
          "name": "crypto-common",
          "version": "0.1.7",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "crypto-common",
          "version": "0.2.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "cssparser-macros",
          "version": "0.7.1",
          "license": "MPL-2.0"
        },
        {
          "name": "cssparser",
          "version": "0.38.0",
          "license": "MPL-2.0"
        },
        {
          "name": "ctor",
          "version": "1.0.13",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "darling_core",
          "version": "0.24.1",
          "license": "MIT"
        },
        {
          "name": "darling_macro",
          "version": "0.24.1",
          "license": "MIT"
        },
        {
          "name": "darling",
          "version": "0.24.1",
          "license": "MIT"
        },
        {
          "name": "defmt-macros",
          "version": "1.2.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "defmt-parser",
          "version": "1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "defmt",
          "version": "1.2.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "deranged",
          "version": "0.5.9",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "derive_more-impl",
          "version": "2.1.1",
          "license": "MIT"
        },
        {
          "name": "derive_more",
          "version": "2.1.1",
          "license": "MIT"
        },
        {
          "name": "digest",
          "version": "0.10.7",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "digest",
          "version": "0.11.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "dirs-sys",
          "version": "0.5.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "dirs",
          "version": "7.0.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "displaydoc",
          "version": "0.2.7",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "document-features",
          "version": "0.2.12",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "dom_query",
          "version": "0.30.0",
          "license": "MIT"
        },
        {
          "name": "downcast-rs",
          "version": "1.2.1",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "dpi",
          "version": "0.1.2",
          "license": "Apache-2.0 AND MIT"
        },
        {
          "name": "dtoa-short",
          "version": "0.3.5",
          "license": "MPL-2.0"
        },
        {
          "name": "dtoa",
          "version": "1.0.11",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "dunce",
          "version": "1.0.5",
          "license": "CC0-1.0 OR MIT-0 OR Apache-2.0"
        },
        {
          "name": "dyn-clone",
          "version": "1.0.20",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "embed-resource",
          "version": "3.0.12",
          "license": "MIT"
        },
        {
          "name": "equivalent",
          "version": "1.0.3",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "erased-serde",
          "version": "0.4.11",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "fastrand",
          "version": "2.5.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "fdeflate",
          "version": "0.3.7",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "filedescriptor",
          "version": "0.8.3",
          "license": "MIT"
        },
        {
          "name": "find-msvc-tools",
          "version": "0.1.16",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "flate2",
          "version": "1.1.11",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "fnv",
          "version": "1.0.7",
          "license": "Apache-2.0 / MIT"
        },
        {
          "name": "foldhash",
          "version": "0.2.0",
          "license": "Zlib"
        },
        {
          "name": "form_urlencoded",
          "version": "1.2.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "fs-set-times",
          "version": "0.20.3",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "futures-channel",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-core",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-io",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-macro",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-sink",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-task",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "futures-util",
          "version": "0.3.34",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "generic-array",
          "version": "0.14.7",
          "license": "MIT"
        },
        {
          "name": "getrandom",
          "version": "0.2.17",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "getrandom",
          "version": "0.3.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "getrandom",
          "version": "0.4.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "glob",
          "version": "0.3.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "hashbrown",
          "version": "0.12.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "hashbrown",
          "version": "0.17.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "heck",
          "version": "0.5.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "hex",
          "version": "0.4.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "html5ever",
          "version": "0.40.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "http-body-util",
          "version": "0.1.5",
          "license": "MIT"
        },
        {
          "name": "http-body",
          "version": "1.1.0",
          "license": "MIT"
        },
        {
          "name": "http",
          "version": "1.5.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "httparse",
          "version": "1.10.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "httpdate",
          "version": "1.0.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "hybrid-array",
          "version": "0.4.15",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "hyper-rustls",
          "version": "0.27.10",
          "license": "Apache-2.0 OR ISC OR MIT"
        },
        {
          "name": "hyper-util",
          "version": "0.1.21",
          "license": "MIT"
        },
        {
          "name": "hyper",
          "version": "1.13.0",
          "license": "MIT"
        },
        {
          "name": "ico",
          "version": "0.6.0",
          "license": "MIT"
        },
        {
          "name": "icu_collections",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_locale_core",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_normalizer_data",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_normalizer",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_properties_data",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_properties",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "icu_provider",
          "version": "2.4.0",
          "license": "Unicode-3.0"
        },
        {
          "name": "ident_case",
          "version": "1.0.1",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "idna_adapter",
          "version": "1.2.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "idna",
          "version": "1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "indexmap",
          "version": "1.9.3",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "indexmap",
          "version": "2.14.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "infer",
          "version": "0.22.0",
          "license": "MIT"
        },
        {
          "name": "io-extras",
          "version": "0.19.0",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "io-lifetimes",
          "version": "2.0.4",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "io-lifetimes",
          "version": "3.0.1",
          "license": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        },
        {
          "name": "ipnet",
          "version": "2.12.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "itoa",
          "version": "1.0.19",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "jiff-core",
          "version": "0.1.2",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "jiff-tzdb-platform",
          "version": "0.1.3",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "jiff-tzdb",
          "version": "0.1.10",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "jiff",
          "version": "0.2.39",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "json-patch",
          "version": "5.0.0",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "jsonptr",
          "version": "0.8.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "keyboard-types",
          "version": "0.8.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "lazy_static",
          "version": "1.5.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "libc",
          "version": "0.2.191",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "litemap",
          "version": "0.8.3",
          "license": "Unicode-3.0"
        },
        {
          "name": "litrs",
          "version": "1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "lock_api",
          "version": "0.4.14",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "log",
          "version": "0.4.35",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "lru-slab",
          "version": "0.1.3",
          "license": "MIT OR Apache-2.0 OR Zlib"
        },
        {
          "name": "markup5ever",
          "version": "0.40.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "matchit",
          "version": "0.8.4",
          "license": "MIT AND BSD-3-Clause"
        },
        {
          "name": "maybe-owned",
          "version": "0.3.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "memchr",
          "version": "2.8.3",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "mime",
          "version": "0.3.18",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "miniz_oxide",
          "version": "0.8.9",
          "license": "MIT OR Zlib OR Apache-2.0"
        },
        {
          "name": "miniz_oxide",
          "version": "0.9.1",
          "license": "MIT OR Zlib OR Apache-2.0"
        },
        {
          "name": "mio",
          "version": "1.2.5",
          "license": "MIT"
        },
        {
          "name": "muda",
          "version": "0.22.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "new_debug_unreachable",
          "version": "1.0.6",
          "license": "MIT"
        },
        {
          "name": "nix",
          "version": "0.28.0",
          "license": "MIT"
        },
        {
          "name": "notify-rust",
          "version": "4.19.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "num-conv",
          "version": "0.2.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "num-traits",
          "version": "0.2.19",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "once_cell",
          "version": "1.21.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "option-ext",
          "version": "0.2.0",
          "license": "MPL-2.0"
        },
        {
          "name": "parking_lot_core",
          "version": "0.9.12",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "parking_lot",
          "version": "0.12.5",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "percent-encoding",
          "version": "2.3.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "phf_codegen",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "phf_generator",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "phf_macros",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "phf_shared",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "phf",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "pin-project-lite",
          "version": "0.2.18",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "plist",
          "version": "1.10.3",
          "license": "MIT"
        },
        {
          "name": "png",
          "version": "0.18.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "portable-pty",
          "version": "0.9.0",
          "license": "MIT"
        },
        {
          "name": "potential_utf",
          "version": "0.1.6",
          "license": "Unicode-3.0"
        },
        {
          "name": "powerfmt",
          "version": "0.2.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "precomputed-hash",
          "version": "0.1.1",
          "license": "MIT"
        },
        {
          "name": "proc-macro2",
          "version": "1.0.107",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "quick-xml",
          "version": "0.42.0",
          "license": "MIT"
        },
        {
          "name": "quinn-proto",
          "version": "0.11.19",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "quinn-udp",
          "version": "0.5.16",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "quinn",
          "version": "0.11.12",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "quote",
          "version": "1.0.47",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "rand_core",
          "version": "0.10.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "rand_pcg",
          "version": "0.10.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "rand",
          "version": "0.10.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "raw-window-handle",
          "version": "0.6.2",
          "license": "MIT OR Apache-2.0 OR Zlib"
        },
        {
          "name": "ref-cast-impl",
          "version": "1.0.27",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "ref-cast",
          "version": "1.0.27",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "regex-automata",
          "version": "0.4.19",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "regex-syntax",
          "version": "0.8.12",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "regex",
          "version": "1.13.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "reqwest",
          "version": "0.12.28",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "ring",
          "version": "0.17.14",
          "license": "Apache-2.0 AND ISC"
        },
        {
          "name": "rustc_version",
          "version": "0.4.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "rustc-hash",
          "version": "2.1.3",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "rustls-pki-types",
          "version": "1.16.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "rustls-webpki",
          "version": "0.103.17",
          "license": "ISC"
        },
        {
          "name": "rustls",
          "version": "0.23.46",
          "license": "Apache-2.0 OR ISC OR MIT"
        },
        {
          "name": "ryu",
          "version": "1.0.23",
          "license": "Apache-2.0 OR BSL-1.0"
        },
        {
          "name": "same-file",
          "version": "1.0.6",
          "license": "Unlicense/MIT"
        },
        {
          "name": "schemars_derive",
          "version": "0.8.22",
          "license": "MIT"
        },
        {
          "name": "schemars",
          "version": "0.8.22",
          "license": "MIT"
        },
        {
          "name": "schemars",
          "version": "0.9.0",
          "license": "MIT"
        },
        {
          "name": "schemars",
          "version": "1.2.3",
          "license": "MIT"
        },
        {
          "name": "scopeguard",
          "version": "1.2.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "selectors",
          "version": "0.41.0",
          "license": "MPL-2.0"
        },
        {
          "name": "semver",
          "version": "1.0.28",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_core",
          "version": "1.0.229",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_derive_internals",
          "version": "0.29.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_derive",
          "version": "1.0.229",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_json",
          "version": "1.0.154",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_path_to_error",
          "version": "0.1.20",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_repr",
          "version": "0.1.21",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_spanned",
          "version": "1.1.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_urlencoded",
          "version": "0.7.1",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "serde_with_macros",
          "version": "3.24.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde_with",
          "version": "3.24.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde-untagged",
          "version": "0.1.9",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serde",
          "version": "1.0.229",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serial2",
          "version": "0.2.39",
          "license": "BSD-2-Clause OR Apache-2.0"
        },
        {
          "name": "serialize-to-javascript-impl",
          "version": "0.1.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "serialize-to-javascript",
          "version": "0.1.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "servo_arc",
          "version": "0.5.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "sha2",
          "version": "0.11.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "shared_library",
          "version": "0.1.9",
          "license": "Apache-2.0/MIT"
        },
        {
          "name": "shell-words",
          "version": "1.1.1",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "shlex",
          "version": "2.0.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "simd-adler32",
          "version": "0.3.10",
          "license": "MIT"
        },
        {
          "name": "siphasher",
          "version": "1.0.4",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "slab",
          "version": "0.4.12",
          "license": "MIT"
        },
        {
          "name": "smallvec",
          "version": "1.16.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "socket2",
          "version": "0.6.5",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "softbuffer",
          "version": "0.4.8",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "stable_deref_trait",
          "version": "1.2.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "static_vcruntime",
          "version": "3.0.0",
          "license": "MIT OR Apache-2.0 OR Zlib"
        },
        {
          "name": "string_cache_codegen",
          "version": "0.11.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "string_cache",
          "version": "0.11.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "strsim",
          "version": "0.11.1",
          "license": "MIT"
        },
        {
          "name": "subtle",
          "version": "2.6.1",
          "license": "BSD-3-Clause"
        },
        {
          "name": "syn",
          "version": "2.0.119",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "syn",
          "version": "3.0.10",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "sync_wrapper",
          "version": "1.0.2",
          "license": "Apache-2.0"
        },
        {
          "name": "synstructure",
          "version": "0.14.0",
          "license": "MIT"
        },
        {
          "name": "tao",
          "version": "0.38.0",
          "license": "Apache-2.0"
        },
        {
          "name": "tauri-build",
          "version": "2.8.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-codegen",
          "version": "2.8.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-macros",
          "version": "2.8.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-plugin-notification",
          "version": "2.8.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-plugin",
          "version": "2.8.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-runtime-wry",
          "version": "2.13.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-runtime",
          "version": "2.13.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-utils",
          "version": "2.11.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tauri-winres",
          "version": "0.3.7",
          "license": "MIT"
        },
        {
          "name": "tauri-winrt-notification",
          "version": "0.8.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "tauri",
          "version": "2.13.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "tempfile",
          "version": "3.27.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "tendril",
          "version": "0.5.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "thiserror-impl",
          "version": "1.0.69",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "thiserror-impl",
          "version": "2.0.21",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "thiserror",
          "version": "1.0.69",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "thiserror",
          "version": "2.0.21",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "time-core",
          "version": "0.1.9",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "time-macros",
          "version": "0.2.32",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "time",
          "version": "0.3.55",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "tinystr",
          "version": "0.8.5",
          "license": "Unicode-3.0"
        },
        {
          "name": "tinyvec",
          "version": "1.13.3",
          "license": "Zlib OR Apache-2.0 OR MIT"
        },
        {
          "name": "tokio-macros",
          "version": "2.7.2",
          "license": "MIT"
        },
        {
          "name": "tokio-rustls",
          "version": "0.26.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "tokio",
          "version": "1.54.1",
          "license": "MIT"
        },
        {
          "name": "toml_datetime",
          "version": "1.1.3+spec-1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "toml_parser",
          "version": "1.1.7+spec-1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "toml_writer",
          "version": "1.2.0+spec-1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "toml",
          "version": "1.2.0+spec-1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "tower-http",
          "version": "0.6.11",
          "license": "MIT"
        },
        {
          "name": "tower-layer",
          "version": "0.3.3",
          "license": "MIT"
        },
        {
          "name": "tower-service",
          "version": "0.3.3",
          "license": "MIT"
        },
        {
          "name": "tower",
          "version": "0.5.3",
          "license": "MIT"
        },
        {
          "name": "tracing-attributes",
          "version": "0.1.31",
          "license": "MIT"
        },
        {
          "name": "tracing-core",
          "version": "0.1.36",
          "license": "MIT"
        },
        {
          "name": "tracing",
          "version": "0.1.44",
          "license": "MIT"
        },
        {
          "name": "tray-icon",
          "version": "0.27.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "try-lock",
          "version": "0.2.5",
          "license": "MIT"
        },
        {
          "name": "typeid",
          "version": "1.0.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "typenum",
          "version": "1.20.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "unicode-ident",
          "version": "1.0.27",
          "license": "(MIT OR Apache-2.0) AND Unicode-3.0"
        },
        {
          "name": "unicode-segmentation",
          "version": "1.13.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "untrusted",
          "version": "0.9.0",
          "license": "ISC"
        },
        {
          "name": "url",
          "version": "2.5.8",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "urlpattern",
          "version": "0.6.0",
          "license": "MIT"
        },
        {
          "name": "utf_types",
          "version": "1.0.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "utf8_iter",
          "version": "1.1.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "uuid",
          "version": "1.29.0",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "version_check",
          "version": "0.9.5",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "walkdir",
          "version": "2.5.0",
          "license": "Unlicense/MIT"
        },
        {
          "name": "want",
          "version": "0.3.2",
          "license": "MIT"
        },
        {
          "name": "web_atoms",
          "version": "0.3.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "web-time",
          "version": "1.1.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "webpki-roots",
          "version": "1.0.12",
          "license": "CDLA-Permissive-2.0"
        },
        {
          "name": "webview2-com-macros",
          "version": "0.8.1",
          "license": "MIT"
        },
        {
          "name": "webview2-com-sys",
          "version": "0.39.1",
          "license": "MIT"
        },
        {
          "name": "webview2-com",
          "version": "0.39.1",
          "license": "MIT"
        },
        {
          "name": "winapi-util",
          "version": "0.1.11",
          "license": "Unlicense OR MIT"
        },
        {
          "name": "winapi-x86_64-pc-windows-gnu",
          "version": "0.4.0",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "winapi",
          "version": "0.3.9",
          "license": "MIT/Apache-2.0"
        },
        {
          "name": "window-vibrancy",
          "version": "0.8.1",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "windows_x86_64_gnu",
          "version": "0.52.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-collections",
          "version": "0.3.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-core",
          "version": "0.62.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-future",
          "version": "0.3.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-implement",
          "version": "0.60.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-interface",
          "version": "0.59.3",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-link",
          "version": "0.2.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-numerics",
          "version": "0.3.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-result",
          "version": "0.4.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-strings",
          "version": "0.5.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-sys",
          "version": "0.52.0",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-sys",
          "version": "0.61.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-targets",
          "version": "0.52.6",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-threading",
          "version": "0.2.1",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows-version",
          "version": "0.1.7",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "windows",
          "version": "0.62.2",
          "license": "MIT OR Apache-2.0"
        },
        {
          "name": "winnow",
          "version": "1.0.5",
          "license": "MIT"
        },
        {
          "name": "winreg",
          "version": "0.10.1",
          "license": "MIT"
        },
        {
          "name": "winx",
          "version": "0.36.4",
          "license": "Apache-2.0 WITH LLVM-exception"
        },
        {
          "name": "writeable",
          "version": "0.6.4",
          "license": "Unicode-3.0"
        },
        {
          "name": "wry",
          "version": "0.58.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "yoke-derive",
          "version": "0.8.4",
          "license": "Unicode-3.0"
        },
        {
          "name": "yoke",
          "version": "0.8.4",
          "license": "Unicode-3.0"
        },
        {
          "name": "zerofrom-derive",
          "version": "0.1.8",
          "license": "Unicode-3.0"
        },
        {
          "name": "zerofrom",
          "version": "0.1.8",
          "license": "Unicode-3.0"
        },
        {
          "name": "zeroize",
          "version": "1.9.2",
          "license": "Apache-2.0 OR MIT"
        },
        {
          "name": "zerotrie",
          "version": "0.2.5",
          "license": "Unicode-3.0"
        },
        {
          "name": "zerovec-derive",
          "version": "0.11.7",
          "license": "Unicode-3.0"
        },
        {
          "name": "zerovec",
          "version": "0.11.9",
          "license": "Unicode-3.0"
        },
        {
          "name": "zlib-rs",
          "version": "0.6.9",
          "license": "Zlib"
        },
        {
          "name": "zmij",
          "version": "1.0.23",
          "license": "MIT"
        }
      ]
    },
    "npm": [
      {
        "name": "node_modules/@oxc-project/types",
        "version": "0.160.0",
        "license": "MIT"
      },
      {
        "name": "node_modules/@rolldown/binding-android-arm-eabi",
        "version": "1.3.4",
        "license": "MIT"
      },
      {
        "name": "node_modules/@rolldown/binding-android-arm64",
        "version": "1.3.4",
        "license": "MIT"
      },
      {
        "name": "node_modules/@rolldown/binding-darwin-arm64",
        "version": "1.3.4",
        "license": "MIT"
      },
      {
        "name": "node_modules/@rolldown/binding-darwin-x64",
        "version": "1.3.4",
        "license": "MIT"
      },
      {
        "name": "node_modules/@rolldown/binding-freebsd-x64",
        "version": "1.3.4",
        "license": "MIT"
      },
      {
        "name": "node_modules/@rolldown/binding-linux-arm-gnueabihf",
        "version": "1.3.4",
        "license": "MIT"
      },
      {
        "name": "node_modules/@rolldown/binding-linux-arm64-gnu",
        "version": "1.3.4",
        "license": "MIT"
      },
      {
        "name": "node_modules/@rolldown/binding-linux-arm64-musl",
        "version": "1.3.4",
        "license": "MIT"
      },
      {
        "name": "node_modules/@rolldown/binding-linux-ppc64-gnu",
        "version": "1.3.4",
        "license": "MIT"
      },
      {
        "name": "node_modules/@rolldown/binding-linux-s390x-gnu",
        "version": "1.3.4",
        "license": "MIT"
      },
      {
        "name": "node_modules/@rolldown/binding-linux-x64-gnu",
        "version": "1.3.4",
        "license": "MIT"
      },
      {
        "name": "node_modules/@rolldown/binding-linux-x64-musl",
        "version": "1.3.4",
        "license": "MIT"
      },
      {
        "name": "node_modules/@rolldown/binding-openharmony-arm64",
        "version": "1.3.4",
        "license": "MIT"
      },
      {
        "name": "node_modules/@rolldown/binding-wasm32-wasi",
        "version": "1.3.4",
        "license": "MIT"
      },
      {
        "name": "node_modules/@rolldown/binding-win32-arm64-msvc",
        "version": "1.3.4",
        "license": "MIT"
      },
      {
        "name": "node_modules/@rolldown/binding-win32-x64-msvc",
        "version": "1.3.4",
        "license": "MIT"
      },
      {
        "name": "node_modules/@rolldown/pluginutils",
        "version": "1.1.1",
        "license": "MIT"
      },
      {
        "name": "node_modules/@tauri-apps/api",
        "version": "2.13.0",
        "license": "Apache-2.0 OR MIT"
      },
      {
        "name": "node_modules/@tauri-apps/cli",
        "version": "2.13.0",
        "license": "Apache-2.0 OR MIT"
      },
      {
        "name": "node_modules/@tauri-apps/cli-darwin-arm64",
        "version": "2.13.0",
        "license": "Apache-2.0 OR MIT"
      },
      {
        "name": "node_modules/@tauri-apps/cli-darwin-x64",
        "version": "2.13.0",
        "license": "Apache-2.0 OR MIT"
      },
      {
        "name": "node_modules/@tauri-apps/cli-linux-arm-gnueabihf",
        "version": "2.13.0",
        "license": "Apache-2.0 OR MIT"
      },
      {
        "name": "node_modules/@tauri-apps/cli-linux-arm64-gnu",
        "version": "2.13.0",
        "license": "Apache-2.0 OR MIT"
      },
      {
        "name": "node_modules/@tauri-apps/cli-linux-arm64-musl",
        "version": "2.13.0",
        "license": "Apache-2.0 OR MIT"
      },
      {
        "name": "node_modules/@tauri-apps/cli-linux-riscv64-gnu",
        "version": "2.13.0",
        "license": "Apache-2.0 OR MIT"
      },
      {
        "name": "node_modules/@tauri-apps/cli-linux-x64-gnu",
        "version": "2.13.0",
        "license": "Apache-2.0 OR MIT"
      },
      {
        "name": "node_modules/@tauri-apps/cli-linux-x64-musl",
        "version": "2.13.0",
        "license": "Apache-2.0 OR MIT"
      },
      {
        "name": "node_modules/@tauri-apps/cli-win32-arm64-msvc",
        "version": "2.13.0",
        "license": "Apache-2.0 OR MIT"
      },
      {
        "name": "node_modules/@tauri-apps/cli-win32-ia32-msvc",
        "version": "2.13.0",
        "license": "Apache-2.0 OR MIT"
      },
      {
        "name": "node_modules/@tauri-apps/cli-win32-x64-msvc",
        "version": "2.13.0",
        "license": "Apache-2.0 OR MIT"
      },
      {
        "name": "node_modules/@xterm/addon-fit",
        "version": "0.11.0",
        "license": "MIT"
      },
      {
        "name": "node_modules/@xterm/xterm",
        "version": "6.0.0",
        "license": "MIT"
      },
      {
        "name": "node_modules/detect-libc",
        "version": "2.1.2",
        "license": "Apache-2.0"
      },
      {
        "name": "node_modules/fdir",
        "version": "6.5.0",
        "license": "MIT"
      },
      {
        "name": "node_modules/fsevents",
        "version": "2.3.3",
        "license": "MIT"
      },
      {
        "name": "node_modules/lightningcss",
        "version": "1.33.0",
        "license": "MPL-2.0"
      },
      {
        "name": "node_modules/lightningcss-android-arm64",
        "version": "1.33.0",
        "license": "MPL-2.0"
      },
      {
        "name": "node_modules/lightningcss-darwin-arm64",
        "version": "1.33.0",
        "license": "MPL-2.0"
      },
      {
        "name": "node_modules/lightningcss-darwin-x64",
        "version": "1.33.0",
        "license": "MPL-2.0"
      },
      {
        "name": "node_modules/lightningcss-freebsd-x64",
        "version": "1.33.0",
        "license": "MPL-2.0"
      },
      {
        "name": "node_modules/lightningcss-linux-arm-gnueabihf",
        "version": "1.33.0",
        "license": "MPL-2.0"
      },
      {
        "name": "node_modules/lightningcss-linux-arm64-gnu",
        "version": "1.33.0",
        "license": "MPL-2.0"
      },
      {
        "name": "node_modules/lightningcss-linux-arm64-musl",
        "version": "1.33.0",
        "license": "MPL-2.0"
      },
      {
        "name": "node_modules/lightningcss-linux-x64-gnu",
        "version": "1.33.0",
        "license": "MPL-2.0"
      },
      {
        "name": "node_modules/lightningcss-linux-x64-musl",
        "version": "1.33.0",
        "license": "MPL-2.0"
      },
      {
        "name": "node_modules/lightningcss-win32-arm64-msvc",
        "version": "1.33.0",
        "license": "MPL-2.0"
      },
      {
        "name": "node_modules/lightningcss-win32-x64-msvc",
        "version": "1.33.0",
        "license": "MPL-2.0"
      },
      {
        "name": "node_modules/nanoid",
        "version": "3.3.20",
        "license": "MIT"
      },
      {
        "name": "node_modules/napi-windows-process-start-time",
        "version": "0.1.0",
        "license": "MIT"
      },
      {
        "name": "node_modules/picocolors",
        "version": "1.1.1",
        "license": "ISC"
      },
      {
        "name": "node_modules/picomatch",
        "version": "4.0.7",
        "license": "MIT"
      },
      {
        "name": "node_modules/postcss",
        "version": "8.5.34",
        "license": "MIT"
      },
      {
        "name": "node_modules/rolldown",
        "version": "1.3.4",
        "license": "MIT"
      },
      {
        "name": "node_modules/source-map-js",
        "version": "1.3.0",
        "license": "BSD-3-Clause"
      },
      {
        "name": "node_modules/tinyglobby",
        "version": "0.2.17",
        "license": "MIT"
      },
      {
        "name": "node_modules/typescript",
        "version": "5.9.3",
        "license": "Apache-2.0"
      },
      {
        "name": "node_modules/vite",
        "version": "8.4.0",
        "license": "MIT"
      }
    ],
    "bundled_cage": [],
    "excluded_cage": {
      "release": "https://github.com/Lee-xeo/Claude-Cage/releases/tag/v0.2.3",
      "assets": [
        {
          "name": "Cage-0.2.3-linux-amd64.deb",
          "bytes": 129668064,
          "sha256": "81ce870856b9581deb28b83219b8c86dbfc629b739305923b75078d7bd3df7cf"
        },
        {
          "name": "Cage-0.2.3-macos-amd64.dmg",
          "bytes": 340713354,
          "sha256": "29dd1cdd9f3e61d9fdfb5322b96e19e104e899e7ef8ab7a041428e8269599a6e"
        },
        {
          "name": "Cage-0.2.3-macos-arm64.dmg",
          "bytes": 143151433,
          "sha256": "8aa93bbd3ea65100310cfe5047cf4b504fcfd9acb5639ceb3acd5d2df8ce1b84"
        },
        {
          "name": "Cage-0.2.3-windows-amd64-setup.exe",
          "bytes": 424916424,
          "sha256": "2cf85589d1b2056ee6c2c8bf7867a5c43d4b9bd3577eb0bc918f9fb577b5a366"
        }
      ]
    }
  },
  "evidence": {
    "offline": false,
    "targets": [
      "x86_64-unknown-linux-gnu",
      "x86_64-apple-darwin",
      "aarch64-apple-darwin",
      "x86_64-pc-windows-msvc",
      "x86_64-pc-windows-gnu"
    ],
    "npm_packages": 58,
    "lockfiles": {
      "cargo_sha256": "bff0a18e0268425401a07255cee9caaf93c20706bcc664beed4b606af10ba315",
      "npm_sha256": "ea054a268c4d764d475a5b3b6cf2fb69b1d78316575318c07e461d5b4afc2b72"
    }
  }
}
```

</details>

<details>
<summary>发布脚本测试：退出 0</summary>

```text
$ node --test scripts/*.test.mjs
✔ privacy rules identify LAN literals, secret formats, host paths and undeclared links (7.2524ms)
✔ the repository privacy gate returns JSON and never emits matching values (646.2286ms)
✔ an installer set from each native platform yields verified checksums (13.02ms)
✔ verification rejects a partial pair, a corrupt artifact and undeclared installers (1065.5976ms)
✔ GPL-family variants fail the same license gate used by package audit (0.6634ms)
✔ MSI table verification checks product, version, payload, and embedded streams (1.0069ms)
✔ host diagnosis reports invalid proxy data without reflecting it (1306.9007ms)
✔ host diagnosis describes missing optional model and network services without probing them (1134.3568ms)
✔ desktop source audit rejects new LAN, loopback and model endpoint literals (6.0912ms)
✔ host diagnosis tests a local proxy listener by TCP without a request body (1231.1672ms)
✔ only a genuine metadata sidecar for a declared artifact is ignored (168.073ms)
✔ argument failures print one diagnosis and a machine-readable failure (207.6943ms)
✔ the host launcher preserves the requested verify directory and exit code (2049.0239ms)
✔ Windows lock policy rejects inheritance, elevated user rights, foreign owners and reparse points (1.2488ms)
✔ Unix lock policy requires a root-owned directory and private single-link user file (0.7491ms)
ℹ tests 15
ℹ suites 0
ℹ pass 15
ℹ fail 0
ℹ cancelled 0
ℹ skipped 0
ℹ todo 0
ℹ duration_ms 7284.4323
```

</details>

<details>
<summary>主机诊断：退出 0</summary>

```text
$ node scripts/diagnose-host.mjs
{"schema":1,"operation":"diagnose-host","platform":"win32","architecture":"x64","passed":true,"webview2":{"status":"installed","version":"138.0.3351.109"},"personal_lock":{"status":"compliant","checks":["icacls","protected-acl","machine-owner","exact-user-access"]},"loopback":{"status":"reachable"},"proxy":{"status":"not_configured","message":"Optional TCP proxy check is not configured."},"brain":{"status":"not_configured","message":"Optional local model is not configured; offline rules are available."},"agentd":{"status":"not_configured","message":"Optional local network service is not configured; local tools remain available."},"disk":{"status":"available","free_mib":545040}}
```

</details>

<details>
<summary>开源隐私门禁：退出 0</summary>

```text
$ node scripts/oss-privacy-check.mjs
{"schema":1,"operation":"oss-privacy-check","passed":true,"scanned_files":392,"approved_findings":502,"findings":[]}
```

</details>

<details>
<summary>Windows 原生离线打包：退出 0</summary>

```text
$ powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File scripts/build-release.ps1 -Offline -OutputDirectory <RELEASE_DIR>
{"schema":1,"passed":true,"platform":"win32","version":"0.1.0","directory":"<RELEASE_DIR>","manifest_sha256":"5016790d7f4d03fd3510d6f257659e8fd168e58dcdf5c5436dac0632e4f753c2","artifacts":[{"name":"Bridge_0.1.0_x64_en-US.msi","bytes":9027584,"sha256":"28116f6ef877d27386a0a08ed7777c3b6dcf128c002e9bb9654180c97647d974"},{"name":"Bridge_0.1.0_x64-setup.exe","bytes":5844757,"sha256":"1f7124c27dd2919f69b91362af3d1a5c75e4b2ab108706af6c9cd77e22afb3dc"}],"msi":{"product_name":"Bridge","product_version":"0.1.0","payload":["bridge-v4-desktop.exe","cell-runner.exe"],"cabinet":"embedded","extra_streams":0},"operation":"build","offline":true,"host":"x86_64-pc-windows-msvc","compiler":"rustc 1.94.0 (4a4ef493e 2026-03-02)","lockfiles":{"cargo_sha256":"bff0a18e0268425401a07255cee9caaf93c20706bcc664beed4b606af10ba315","npm_sha256":"ea054a268c4d764d475a5b3b6cf2fb69b1d78316575318c07e461d5b4afc2b72"},"checks":["preflight","native-bundle","sha256","msi-tables"]}
```

</details>

<details>
<summary>Windows 安装包验证：退出 0</summary>

```text
$ powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File scripts/build-release.ps1 -VerifyDirectory <RELEASE_DIR>
{"schema":1,"passed":true,"platform":"win32","version":"0.1.0","directory":"<RELEASE_DIR>","manifest_sha256":"5016790d7f4d03fd3510d6f257659e8fd168e58dcdf5c5436dac0632e4f753c2","artifacts":[{"name":"Bridge_0.1.0_x64_en-US.msi","bytes":9027584,"sha256":"28116f6ef877d27386a0a08ed7777c3b6dcf128c002e9bb9654180c97647d974"},{"name":"Bridge_0.1.0_x64-setup.exe","bytes":5844757,"sha256":"1f7124c27dd2919f69b91362af3d1a5c75e4b2ab108706af6c9cd77e22afb3dc"}],"msi":{"product_name":"Bridge","product_version":"0.1.0","payload":["bridge-v4-desktop.exe","cell-runner.exe"],"cabinet":"embedded","extra_streams":0},"operation":"verify"}
```

</details>

<details>
<summary>SHA256SUMS 与独立复算：退出 0</summary>

```text
$ Get-Content SHA256SUMS; Get-FileHash -Algorithm SHA256 -LiteralPath <ARTIFACT>
28116f6ef877d27386a0a08ed7777c3b6dcf128c002e9bb9654180c97647d974  Bridge_0.1.0_x64_en-US.msi
Bridge_0.1.0_x64_en-US.msi: OK
1f7124c27dd2919f69b91362af3d1a5c75e4b2ab108706af6c9cd77e22afb3dc  Bridge_0.1.0_x64-setup.exe
Bridge_0.1.0_x64-setup.exe: OK
```

</details>

<details>
<summary>依赖清单与 M5 收口的工作区：两个命令均无输出</summary>

```text
$ git diff --exit-code c3cf27c -- desktop/src-tauri/Cargo.toml desktop/src-tauri/Cargo.lock desktop/package.json desktop/package-lock.json
$ git status --porcelain --untracked-files=all

```

</details>
