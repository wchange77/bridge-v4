# v0.2.0 P1 主机默认值清理

基线为 `origin/main` 的 `d4165c1`，即 `v0.1.0`。交付分支为 `feat/oss-v020-zero-legacy-hardcode`。

## 配置与运行结果

- 「问舰桥」从运行时状态提取主机名，经现有可见性过滤后放入系统提示。状态暂不可用时传空名单。
- 接入中心用已登记且可用的主机生成添加计划。升级计划核对中枢和名称冲突，安装步骤从已配置的 agent-kit 正本取副本后执行。
- 用量按 `usage_codex_keys` 中的主机与环境变量名映射分组。LiteLLM 使用 `hub.name`，本机是中枢时优先使用 `machine`，缺省使用 `gateway`。
- 流程页用本机同源接口探测代理，并提示通过已配置的代理打开。实时页用 SSE 主机表、状态数据和主机名配色。总览按实际主机数画星形或环形图，清理页按接口给出的主机和盘符查询容量。
- 舰艇静态资源按样式表中的 `data-h` 主机标签做通用脱敏，并过滤主机专用颜色变量与原有的私网地址。隔离实例验证了资源的 GET、HEAD 和 JavaScript 语法。

配置样例里的值是环境变量名，进程从这些名字生成用量分类。

```json
{
  "machine": "box-a",
  "hub": {"local": true, "name": "box-a"},
  "usage_codex_keys": {
    "box-a": "EXAMPLE_PRIMARY_KEY",
    "box-b": "EXAMPLE_SECONDARY_KEY"
  }
}
```

## 白名单外的遗留

严格文件白名单限制了整仓验收范围。以下运行路径仍有基线默认值。

- `static/app.js` 和 `static/core/fmt.js` 仍提供旧主机表。外壳首次加载时会用它显示在线总数，项目页等其他页面仍会用它生成选项。
- `static/views/net.js` 仍显示本机代理的固定端口。舰艇监听缺省值和公司部署模板也使用该端口，舰艇启动可经配置覆盖。
- `rust/kernel/src/status.rs`、`rust/kernel/src/kitcall.rs` 和 `rust/kernel/src/curate.rs` 仍提供旧中枢或 SSH 目标的缺省值。`rust/kernel/src/data.rs` 仍按主机名前缀判断 Windows 的盘符分组。
- `rust/kernel/src/onboard/mod.rs` 仍导入旧的 `FOUR` 符号。兼容导出提供空数组，空注册表返回空清单。

## 验收命令和输出

Rust 与浏览器均在独立网络命名空间运行，测试用临时服务使用动态端口。输出中的工作目录和缓存目录分别记为 `$WORKTREE`、`$CARGO_TARGET_DIR`。

### Rust 工作区测试

```bash
bwrap --unshare-net --bind / / --proc /proc --dev-bind /dev /dev --tmpfs /srv --tmpfs /tmp -- \
  env TMPDIR=/tmp CARGO_TARGET_DIR="$CARGO_TARGET_DIR" \
  cargo test --locked --manifest-path rust/Cargo.toml --workspace
```

<details>
<summary>实跑输出</summary>

```text
    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.05s
     Running unittests src/main.rs ($CARGO_TARGET_DIR/debug/deps/bridge-b0ac9a57a6e65c22)

running 123 tests
test auth::prefix_collisions_on_legacy_node_tokens_do_not_change_their_scope ... ok
test auth::scoped_tokens_are_mutually_exclusive ... ok
test cards::tests::batch_limit ... ok
test cards::tests::disabled_suite_does_not_record_a_choice_or_call_the_handler ... ok
test cards::tests::annotate_backfills_fields_but_not_the_decision ... ok
test cards::tests::agent_ask_card_needs_options_and_recommendation ... ok
test cron::tests::only_recent_results_can_be_served_while_refreshing ... ok
test cards::tests::no_or_broken_or_foreign_recommendation_is_none ... ok
test committer::tests::only_registered_paths ... ok
test config::profile_and_database_defaults_are_explicit ... ok
test cards::tests::decide_rec_rejects_whole_batch_when_a_recommendation_changed ... ok
test cards::tests::already_decided_card_rejects_batch ... ok
test cards::tests::gone_stays_done_other_errors_reopen ... ok
test cards::tests::mixed_or_unbatchable_batch_is_rejected_whole ... ok
test cards::tests::view_groups_cards_and_lists_batch_choices ... ok
test cards::tests::view_carries_recommendation_with_label_and_why ... ok
test data::tests::heads ... ok
test data::tests::stamps_and_kinds ... ok
test files::tests::rel_paths ... ok
test fleet::tests::preserves_device_order_for_zero_one_four_and_nine ... ok
test cron::tests::refresh_tries_again_if_rerun_invalidates_the_first_collection ... ok
test fleet::tests::cleans_negative_df_and_keeps_original_byte_counts ... ok
test cards::tests::fb0041_ask_close_by_id_or_ref_only_closes_ask_cards ... ok
test kitcall::tests::b64_and_quote ... ok
test http_client::tests::proxy_bypass_and_framing ... ok
test members::registry::invalid_repo_name_does_not_grant_the_default_repository ... ok
test cards::tests::decide_rec_applies_each_cards_own_recommendation ... ok
test live::tests::malformed_job_row_does_not_hide_other_completions ... ok
test data::tests::dups_and_hosts_caches_hit_and_invalidate_on_change ... ok
test maintenance::pairing_uses_code_once_and_expires ... ok
test git_gate::receive::branch_acl_matrix ... ok
test members::view::repo_alias_cannot_authorize_a_project ... ok
test cards::tests::one_handler_failure_is_reported_and_that_card_stays_open ... ok
test nodes::tests::guest_address_cannot_use_an_internal_nodes_longer_deadline ... ok
test nodes::tests::damaged_registry_stays_intact_and_does_not_spend_code ... ok
test ask::tests::same_as_python ... ok
test nodes::tests::each_pairing_reply_keeps_its_own_deadline ... ok
test cards::tests::batch_keep_closes_all_and_calls_handler_for_each ... ok
test nodes::wire::websocket_accept_is_rfc_example ... ok
test nodes::tests::simultaneous_pairing_cannot_duplicate_a_device ... ok
test onboard::plan::add_agent_requires_a_registered_host ... ok
test git_gate::git_cases_match_python ... ok
test nodes::wire::node_deadline_is_checked_before_queued_work_is_sent ... ok
test ops::deployment_rejects_uncertain_busy_state ... ok
test platform::tests::local_time_and_day_start_are_consistent ... ok
test platform::tests::metadata_and_private_files_work_portably ... ok
test plugins::tests::fleet_decisions_and_dups_caches_hit_exact_bytes_and_invalidate_on_version_or_stamp ... ok
test onboard::plan::upgrade_uses_the_registered_hub_and_checks_name_conflicts ... ok
test plugins::tests::filtered_responses_do_not_cross_identity_or_policy_stamp ... ok
test plugins::tests::only_current_status_generation_can_retain_responses ... ok
test plugins::tests::pending_refresh_is_scoped_to_generation_and_released_on_drop ... ok
test members::static_files::static_host_labels_and_private_addresses_are_scrubbed ... ok
test py::json_tests::http_roundtrips_duty_timestamp ... ok
test cron::tests::same_as_python ... ok
test py::tests::csv_like_python ... ok
test git_gate::receive::git_guard_extracts_work_id_ignores_missing_db_and_blocks_escalations ... ok
test py::tests::floats_like_python ... ok
test py::tests::int_and_repr ... ok
test py::tests::lines ... ok
test pow::tests::work_ids_match_the_v4_calendar_format ... ok
test py::tests::pretty_like_python ... ok
test py::tests::sha1_known ... ok
test py::tests::json_file_concurrent_write_during_read_never_binds_stale_value_to_latest_version ... ok
test pyup::tests::wrong_key_is_refused ... ok
test py::tests::json_file_cache_hits_and_invalidates_immediately ... ok
test pyup::tests::signs_both_and_unwraps ... ok
test plugins::tests::large_responses_are_bounded_by_bytes ... ok
test nodes::tests::same_as_python ... ok
test llm::tests::same_as_python ... ok
test live::tests::job_change_during_refresh_is_sampled_again ... ok
test registry::tests::live_prefixes_and_rollback ... ok
test remote::memory_write::tests::concurrent_writes_keep_every_count ... ok
test registry::tests::records_prefix_and_rollback ... ok
test registry::tests::tailscale_tiered_routes_and_proxy_net_page ... ok
test remote::tests::roles_status_discards_invalidated_and_older_samples ... ok
test remote::tests::tailscale_target_validation_blocks_flags_and_injection ... ok
test remote::tests::tailscale_parsers_and_post_enforce_tiered_safety ... ok
test summary::active_work_and_local_day ... ok
test suites::tests::background_job_reports_completion_result ... ok
test registry::tests::cluster_routes_and_drop ... ok
test suites::tests::reopening_invalidates_a_listener_that_missed_the_close ... ok
test remote::tests::successful_proxy_snapshot_can_be_reused_for_one_refresh_window ... ok
test vessel::clean_auth::blake2b::tests::matches_rfc_and_reference_vectors ... ok
test live::tests::stream_drops_snapshot_when_filter_fails ... ok
test vessel::clean_auth::tests::browse_rejects_a_grant_revoked_during_projection ... ok
test vessel::clean_auth::tests::canonical_paths_and_blake2b_vector ... ok
test vessel::clean_auth::tests::corrupted_cleanup_index_and_boundary_versions ... ok
test cards::tests::same_as_python ... ok
test vessel::clean_auth::tests::manifest_key_is_atomic_private_and_never_follows_symlinks ... ok
test vessel::files::tests::acl_unsafe_names_and_descriptor_boundary ... ok
test usage::tests::same_as_python ... ok
test vessel::files::tests::bounded_streams_and_cancelled_uploads ... ok
test live::tests::silent_pulse_has_a_deadline_before_its_first_sample ... ok
test vessel::files::tests::trash_keeps_payload_and_durable_original_path ... ok
test vessel::files::tests::trash_manifest_describes_the_inode_that_was_moved ... ok
test vessel::files::tests::trash_rollback_collision_keeps_both_items_and_syncs_directories ... ok
test vessel::intel_bridge::tests::token_domain_enforces_bm_and_bvl_boundaries_for_v4_routes ... ok
test vessel::files::tests::multi_chunk_streaming_upload_and_download_preserves_bytes_and_eof ... ok
test live::tests::ops_same_as_python ... ok
test vessel::clean_auth::blake2b::tests::matches_coreutils_b2sum_at_block_boundaries ... ok
test py::json_tests::json_loads_same_as_python ... ok
test vessel::alerts::tests::fleet_view_cache_hits_exact_bytes_and_invalidates_immediately ... ok
test live::tests::same_as_python ... ok
test vessel::join::tests::join_metadata_redacts_restricted_labels_and_host_paths ... ok
test vessel::alerts::tests::report_strips_transport_and_blocks_six_private_categories ... ok
test vessel::alerts::tests::threshold_ack_recovery_and_offline_are_distinct_incidents ... ok
test vessel::clean_auth::tests::default_deny_revocation_and_signed_card_lifecycle ... ok
test records::tests::same_as_python ... ok
test vessel::files::tests::slow_uploads_release_all_slots_and_unlink_staging ... ok
test digest::tests::same_as_python ... ok
test git_gate::receive::properties::git_gate_seeded_10000 ... ok
test onboard::plan::matches_python_plans_and_card_text ... ok
test vessel::pod::tests::ready_tasks_use_refs_outside_the_200_branch_projection ... ok
test remote::memory_write::tests::same_as_python ... ok
test pow::tests::four_checks_use_repo_and_locked_evidence ... ok
test live::tests::pump_reconnects_and_reaps_child ... ok
test members::web::tests::fleet_shares_published_health_but_alerts_are_member_scoped ... ok
test members::web::tests::malformed_pod_input_returns_a_structured_bad_request ... ok
test vessel::pod::properties::pod_proof_state_machine_seeded_5000 ... ok
test members::web::tests::vessel_reads_do_not_serialize_login_card_and_revocation ... ok
test vessel::clean_auth::properties::cleanup_state_machine_seeded_10000 ... ok
test members::registry::tests::loads_python_permissions_and_credentials ... ok
test live::tests::response_stream_same_as_python ... ok

test result: ok. 123 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 17.05s

     Running tests/init_vessel.rs ($CARGO_TARGET_DIR/debug/deps/init_vessel-dc5dd8629cd3c9db)

running 5 tests
test concurrent_initializers_publish_one_admin_config_and_key ... ok
test bootstraps_a_shareable_join_document_and_reuses_existing_state ... ok
test rejects_unsafe_paths_permissions_and_partial_model_configuration ... ok
test state_config_runs_vessel_apis_without_personal_runtime ... ok
test join_info_authenticates_devices_and_sessions_and_scopes_projects ... ok

test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 3.51s

     Running unittests src/lib.rs ($CARGO_TARGET_DIR/debug/deps/vessel_intel-967507b3c0fbef15)

running 42 tests
test guard::tests::confirmed_header_accepts_member_identity_only_regardless_of_auth_header_casing ... ok
test guard::tests::rule2_bulk_read_then_egress_triggers_on_count_or_64k_bytes ... ok
test guard::tests::rule1_cross_project_probe_blocks_after_403_and_confirms_multi_project_write ... ok
test acl::tests::authenticate_accepts_base64url_tokens_starting_with_dash_or_underscore ... ok
test guard::tests::rule3_help_form_escalates_on_second_sensitive_probe ... ok
test guard::tests::rule3_sensitive_probe_escalation_blocks_mcp_handover_help_and_git_push ... ok
test guard::tests::rule4_rapid_burst_enumeration_triggers_at_burst_limit_in_60s ... ok
test models::tests::cleartext_addresses_are_limited_to_loopback_lan_and_cgnat ... ok
test models::tests::rejects_malformed_or_credentialed_urls_and_invalid_models ... ok
test models::tests::unconfigured_local_model_is_unavailable_without_a_network_request ... ok
test help::tests::migration_keeps_legacy_grants_consumed_and_preserves_keys ... ok
test outbound::tests::concurrent_requests_leave_reusable_http_connections ... ok
test guard::tests::trajectory_tests::malformed_audit_flags_are_a_storage_error ... ok
test recall::tests::recall_capacity_long_run ... ignored, writes past the full 64 MiB logical quota; run explicitly
test outbound::tests::concurrent_tls_startup_shares_one_client ... ok
test guard::tests::trajectory_tests::confirmed_reads_cannot_exceed_the_hard_limit ... ok
test kb::tests::title_index_repairs_partial_postings_and_discards_orphans ... ok
test review::tests::finalize_applies_accepted_strikes_and_inserts_and_strips_comments ... ok
test review::tests::finalize_rejects_overlapping_accepted_strikes_only ... ok
test mcp::tests::resources_list_bytes_ignore_provider_iteration_order ... ok
test kb::tests::title_index_backfills_old_rows_and_follows_project_renames ... ok
test guard::tests::trajectory_tests::fragment_confirmation_is_shared_by_link_and_member_and_enforced_on_egress ... ok
test bot::tests::karpo_mock_uses_systemone_choice_protocol ... ok
test guard::tests::open_existing_db_rejects_symlinks_sidecars_and_survives_concurrent_reopen ... ok
test guard::tests::trajectory_tests::distinct_sensitive_surfaces_extend_the_hold_without_renewing_it ... ok
test kb::tests::repository_refresh_keeps_a_concurrent_first_write_to_the_same_path ... ok
test recall::tests::lazy_gc_expires_idle_blobs_but_keeps_work_and_shared_references ... ok
test kb::tests::exact_mixed_titles_beat_generic_matches_and_keep_stable_order ... ok
test bot::tests::repeated_context_reorders_equal_repository_names_canonically ... ok
test kb::tests::repository_refresh_reuses_unchanged_documents ... ok
test bot::tests::deepseek_mock_checks_scoped_context_deduplication_and_draft_buttons ... ok
test recall::tests::spill_inline_threshold_idempotency_and_privacy_zero_persist ... ok
test guard::tests::trajectory_tests::dispersed_public_fixtures_are_correlated_by_actor_across_work_contexts ... ok
test bot::tests::prefix_stability_across_adjacent_turns_and_large_context_autospill ... ok
test bot::tests::received_paid_call_is_not_replayed_after_reopen_or_legacy_upgrade ... ok
test recall::tests::older_database_retains_live_pod_work_and_does_not_evict_it_to_admit_new_blobs ... ok
test guard::tests::trajectory_tests::twenty_policy_boundaries_and_normal_flow ... ok
test guard::tests::trajectory_tests::concurrent_enumeration_reservations_enforce_burst_and_cooldown ... ok
test review::properties::batonbox_projection_seeded_5000 ... ok
test kb::tests::title_tree_ranks_over_5000_sections_and_replaces_postings ... ok
test recall::properties::recall_writes_and_utf8_offsets_seeded_5000 ... ok
test recall::tests::utf8_slicing_never_panics_on_multibyte_boundaries ... ok

test result: ok. 41 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 15.03s

     Running unittests src/main.rs ($CARGO_TARGET_DIR/debug/deps/vessel_intel-a596b6b4d00e4b79)

running 1 test
test tests::local_llm_environment_is_optional_but_requires_a_valid_pair ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

     Running tests/bench_guard.rs ($CARGO_TARGET_DIR/debug/deps/bench_guard-8305980dbc6cba9b)

running 3 tests
test guard_recovers_from_a_verified_snapshot_after_database_corruption ... ok
test guard_waits_for_a_separate_sqlite_writer ... ok
test guard_immediate_32_writers ... ok

test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.23s

     Running tests/chat.rs ($CARGO_TARGET_DIR/debug/deps/chat-253b48fbd282af65)

running 2 tests
test chat_isolated_per_project_thread_and_member_write_grant ... ok
test gold_card_delivers_to_assignee_and_posts_one_verified_receipt ... ok

test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.04s

     Running tests/intel.rs ($CARGO_TARGET_DIR/debug/deps/intel-7b17ddcdc15bb0da)

running 10 tests
test cli_rejects_non_utf8_arguments ... ok
test radar_rejected_links_and_untrusted_labels_leave_no_partial_rows ... ok
test radar_drops_the_whole_entry_when_it_belongs_to_another_project ... ok
test six_private_classes_fail_closed ... ok
test mcp_protocol_is_read_only_and_rejects_other_origins ... ok
test reverse_link_replays_scoped_events_over_hyper_and_sse ... ok
test mcp_acl_is_enforced_on_listing_reading_and_search ... ok
test public_skills_and_radar_inbox_have_separate_write_authority ... ok
test approved_local_embeddings_supply_semantic_hits_and_degrade_on_disconnect ... ok
test offline_fts_and_page_tree_return_ranked_project_sections ... ok

test result: ok. 10 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.04s

     Running tests/v4_inc_vessel.rs ($CARGO_TARGET_DIR/debug/deps/v4_inc_vessel-db3ea49b41f35713)

running 5 tests
test guard_cross_project_probe_and_sensitive_probe_block_subsequent_writes ... ok
test batonbox_three_action_review_finalize_link_event_and_mcp_autospill ... ok
test recall_http_and_mcp_enforce_acl_pagination_and_kb_autospill ... ok
test guard_p0_p1_security_hardening_regressions ... ok
test guard_bulk_read_and_rapid_burst_and_work_id_timeline_acl ... ok

test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.10s

   Doc-tests vessel_intel

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
```

</details>

工作区共 190 项通过、0 项失败，一项容量压力测试带有原有的 `#[ignore]`。首次把测试临时目录挂到机械盘时，两条舰艇集成测试在等待启动日志的 10 秒时限内超时。隔离实例单测通过，随后在独立临时内存目录复跑整个工作区通过。首次超时的具体原因未确认。

### Linux release 编译

```bash
bwrap --unshare-net --bind / / --proc /proc --dev-bind /dev /dev --tmpfs /srv --bind "$RUN_TMP/tmp" /tmp -- \
  env TMPDIR=/tmp CARGO_TARGET_DIR="$CARGO_TARGET_DIR" \
  cargo build --release --locked --manifest-path rust/Cargo.toml --bin bridge --bin vessel-intel
```

<details>
<summary>实跑输出</summary>

```text
   Compiling proc-macro2 v1.0.107
   Compiling unicode-ident v1.0.27
   Compiling quote v1.0.47
   Compiling libc v0.2.191
   Compiling version_check v0.9.5
   Compiling find-msvc-tools v0.1.16
   Compiling stable_deref_trait v1.2.1
   Compiling shlex v2.0.1
   Compiling itoa v1.0.19
   Compiling pin-project-lite v0.2.18
   Compiling typenum v1.20.1
   Compiling bytes v1.12.2
   Compiling serde_core v1.0.229
   Compiling cfg-if v1.0.5
   Compiling smallvec v1.16.6
   Compiling futures-core v0.3.34
   Compiling foldhash v0.2.0
   Compiling serde v1.0.229
   Compiling subtle v2.6.1
   Compiling litemap v0.8.3
   Compiling utf_types v1.0.0
   Compiling once_cell v1.21.4
   Compiling writeable v0.6.4
   Compiling icu_properties_data v2.4.0
   Compiling icu_normalizer_data v2.4.0
   Compiling cc v1.12.0
   Compiling zeroize v1.9.2
   Compiling memchr v2.8.3
   Compiling generic-array v0.14.7
   Compiling httparse v1.10.1
   Compiling futures-task v0.3.34
   Compiling equivalent v1.0.3
   Compiling tower-service v0.3.3
   Compiling try-lock v0.2.5
   Compiling syn v3.0.10
   Compiling ring v0.17.14
   Compiling errno v0.3.15
   Compiling mio v1.2.5
   Compiling socket2 v0.6.5
   Compiling hashbrown v0.17.2
   Compiling utf8_iter v1.1.0
   Compiling getrandom v0.2.17
   Compiling synstructure v0.14.0
   Compiling zerovec-derive v0.11.7
   Compiling displaydoc v0.2.7
   Compiling tokio-macros v2.7.2
   Compiling serde_derive v1.0.229
   Compiling http v1.5.0
   Compiling crypto-common v0.1.7
   Compiling signal-hook-registry v1.4.8
   Compiling futures-macro v0.3.34
   Compiling block-buffer v0.10.4
   Compiling rustls-pki-types v1.15.1
   Compiling slab v0.4.12
   Compiling untrusted v0.9.0
   Compiling indexmap v2.14.2
   Compiling digest v0.10.7
   Compiling tracing-core v0.1.36
   Compiling want v0.3.2
   Compiling percent-encoding v2.3.2
   Compiling zmij v1.0.23
   Compiling httpdate v1.0.3
   Compiling rustls v0.23.46
   Compiling atomic-waker v1.1.2
   Compiling pkg-config v0.3.34
   Compiling vcpkg v0.2.15
   Compiling form_urlencoded v1.2.2
   Compiling zerofrom-derive v0.1.8
   Compiling yoke-derive v0.8.4
   Compiling aho-corasick v1.1.5
   Compiling tokio v1.54.1
   Compiling futures-channel v0.3.34
   Compiling tracing v0.1.44
   Compiling sync_wrapper v1.0.2
   Compiling tower-layer v0.3.3
   Compiling serde_json v1.0.154
   Compiling regex-syntax v0.8.12
   Compiling openssl-probe v0.2.2
   Compiling ryu v1.0.23
   Compiling cpufeatures v0.2.17
   Compiling futures-util v0.3.34
   Compiling mime v0.3.18
   Compiling rustls-native-certs v0.8.5
   Compiling sha2 v0.10.9
   Compiling hashlink v0.12.2
   Compiling serde_path_to_error v0.1.20
   Compiling inout v0.1.4
   Compiling bitflags v2.13.2
   Compiling fallible-streaming-iterator v0.1.9
   Compiling matchit v0.8.4
   Compiling libsqlite3-sys v0.40.0
   Compiling fallible-iterator v0.3.0
   Compiling http-body v1.1.0
   Compiling crc32fast v1.5.6
   Compiling cipher v0.4.4
   Compiling hmac v0.12.1
   Compiling http-body-util v0.1.5
   Compiling winnow v0.7.15
   Compiling adler2 v2.0.1
   Compiling bit-vec v0.8.0
   Compiling toml_write v0.1.2
   Compiling simd-adler32 v0.3.10
   Compiling salsa20 v0.10.2
   Compiling pbkdf2 v0.12.2
   Compiling miniz_oxide v0.9.1
   Compiling rtoolbox v0.0.6
   Compiling bridge-kernel v0.1.0 ($WORKTREE/rust/kernel)
   Compiling scrypt v0.11.0
   Compiling ipnet v2.12.2
   Compiling axum-core v0.5.6
   Compiling bit-set v0.8.0
   Compiling rpassword v7.5.4
   Compiling zerofrom v0.1.8
   Compiling yoke v0.8.4
   Compiling zerovec v0.11.9
   Compiling zerotrie v0.2.5
   Compiling flate2 v1.1.11
   Compiling tinystr v0.8.5
   Compiling potential_utf v0.1.6
   Compiling icu_collections v2.4.0
   Compiling icu_locale_core v2.4.0
   Compiling serde_urlencoded v0.7.1
   Compiling serde_spanned v0.6.9
   Compiling toml_datetime v0.6.11
   Compiling regex-automata v0.4.19
   Compiling toml_edit v0.22.27
   Compiling icu_provider v2.4.0
   Compiling icu_normalizer v2.4.0
   Compiling icu_properties v2.4.0
   Compiling idna_adapter v1.2.2
   Compiling idna v1.1.0
   Compiling toml v0.8.23
   Compiling url v2.5.8
   Compiling hyper v1.13.0
   Compiling tower v0.5.3
   Compiling regex v1.13.2
   Compiling fancy-regex v0.20.2
   Compiling hyper-util v0.1.21
   Compiling axum v0.8.9
   Compiling rustls-webpki v0.103.16
   Compiling tokio-rustls v0.26.6
   Compiling hyper-rustls v0.27.10
   Compiling rusqlite v0.43.0
   Compiling vessel-intel v0.1.0 ($WORKTREE/rust/vessel-intel)
    Finished `release` profile [optimized] target(s) in 1m 18s
```

</details>

### 前端导航与组件测试

```bash
node tools/test_nav.js && node tools/test_core.mjs
```

<details>
<summary>实跑输出</summary>

```text
导航：26 个页签分到 7 组，旧地址都能打开；键盘换组 7 个字母
前端新结构：html 转义、组件、26 个页面模块都对；M8 搬过来的页都画得出来
```

</details>

### 真实浏览器与舰艇 HTTP 补验

Chrome 158 从实际页面外壳加载四个修改过的页面，经临时 HTTP 服务回放状态、SSE 和本机代理响应。另起独立舰艇进程，在运行时分配的回环端口检查静态资源。

```text
Chrome 1280px: 13 custom machine cards, 13 distinct map points/colors and 12 hub spokes; live SSE/canvas/GPU dialog, flow and cleanup OK
Chrome 390px: 13 custom machine cards, 13 distinct map points/colors and 12 hub spokes; live SSE/canvas/GPU dialog, flow and cleanup OK
JavaScript exceptions: 0
Vessel HTTP: 7 assets passed GET/HEAD, alias masking and JavaScript syntax
```

### 文件范围和依赖

以下命令均以状态码 0 退出，输出为空。

```bash
git diff --check
git diff --exit-code d4165c1 -- ':(glob)**/Cargo.toml' ':(glob)**/Cargo.lock' ':(glob)**/package.json' ':(glob)**/package-lock.json'
```

使用 Cargo 的锁定元数据检查 Rust 工作区，通过桌面端锁文件核对 npm 许可。

```text
Cargo packages: 167, GPL/AGPL: 0, missing license metadata: 0
Desktop npm lock: 58 packages, 58 license entries, 0 GPL/AGPL entries
```

白名单核对

```text
13 个改动文件均在白名单内
```

### OSS 隐私扫描

```bash
cd desktop && node scripts/oss-privacy-check.mjs
```

```json
{"schema":1,"operation":"oss-privacy-check","passed":true,"scanned_files":408,"approved_findings":481,"findings":[]}
```
