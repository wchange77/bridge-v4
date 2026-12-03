# Bridge v4 局域网舰艇验收

基线 `c3cf27c`。交付分支 `feat/oss-lan-vessel-init`。Linux 强制检查通过，源码和配置模板通过隐私扫描。

| 核验 | 实测 |
|---|---|
| Rust 工作区，`HOME` 和 `TMPDIR` 未设置，纽约时区 | 187 通过，0 失败，0 编译告警。额外单跑默认忽略的 64 MiB 容量测试也通过 |
| Linux release 和 `bridge selftest` | `bridge` 与 `vessel-intel` 构建通过，0 编译告警。个人和舰艇的回环自检均通过 |
| B 档装机演练 | 默认布局和自定义 CIDR、目录各通过 96 项。默认布局从 SIGKILL 到就绪 10.05 秒，包含 10 秒重启等待 |
| TrendRadar feeder | 8 通过，0 失败 |
| 隐私、文件范围及依赖 | 私网 IP、个人账号与主机名、宿主存储路径、疑似凭证、白名单外文件、依赖清单变动均为 0 |
| Windows GNU 交叉检查 | 已安装 Rust 目标。环境缺 `x86_64-w64-mingw32-gcc`，检查停在 `ring` 和 `libsqlite3-sys` 的依赖构建，退出 101 |

舰艇使用状态目录的 `config.json` 作为启动配置。向导最后发布配置文件，使首次启动配置在成员和签名密钥就绪后才可见。入舰接口共用向导的 JSON 结构，项目列表随成员授权变化。B 档的本地模型地址供客户端使用，舰艇继续受出站拒绝规则约束。

## 复跑命令

在仓库根目录执行。`CARGO_TARGET_DIR` 指向独立机械盘缓存，`TEST_TMP` 指向数据盘上的私有临时目录。测试时将沙箱内的 `/tmp` 绑定到该目录。日志中的物理路径改用变量表示。

```sh
: "${CARGO_TARGET_DIR:?set a dedicated build cache}"
: "${TEST_TMP:?set a private test directory on the data drive}"

bwrap --unshare-net --bind / / --proc /proc --dev-bind /dev /dev \
  --tmpfs /srv --bind "$TEST_TMP" /tmp -- \
  env -u HOME -u TMPDIR TZ=America/New_York CARGO_TARGET_DIR="$CARGO_TARGET_DIR" \
  cargo test --locked --manifest-path rust/Cargo.toml --workspace

bwrap --unshare-net --bind / / --proc /proc --dev-bind /dev /dev \
  --tmpfs /srv --bind "$TEST_TMP" /tmp -- \
  env -u HOME -u TMPDIR TZ=America/New_York CARGO_TARGET_DIR="$CARGO_TARGET_DIR" \
  cargo test --locked --manifest-path rust/Cargo.toml -p vessel-intel --lib \
    recall_capacity_long_run -- --ignored --nocapture

TMPDIR="$TEST_TMP" CARGO_TARGET_DIR="$CARGO_TARGET_DIR" \
  cargo build --release --locked --manifest-path rust/Cargo.toml --bin bridge --bin vessel-intel

bwrap --unshare-net --bind / / --proc /proc --dev-bind /dev /dev \
  --tmpfs /srv --bind "$TEST_TMP" /tmp -- \
  env -u HOME -u TMPDIR "$CARGO_TARGET_DIR/release/bridge" selftest

TMPDIR="$TEST_TMP" bash tools/company/vessel-deploy-dryrun.sh \
  --bridge "$CARGO_TARGET_DIR/release/bridge"
TMPDIR="$TEST_TMP" bash tools/company/vessel-deploy-dryrun.sh \
  --bridge "$CARGO_TARGET_DIR/release/bridge" \
  --lan-cidr 192.0.2.0/24 --root /var/lib/bridge-vessel/fixture-install \
  --state /var/lib/bridge-vessel/fixture-install/records \
  --git-root /var/lib/bridge-vessel/fixture-install/repos \
  --shared-root /var/lib/bridge-vessel/fixture-install/artifacts
TMPDIR="$TEST_TMP" python3 -B -m unittest discover \
  -s tools/trend_radar_worker -p 'test_feeder.py' -v

TMPDIR="$TEST_TMP" CARGO_TARGET_DIR="$CARGO_TARGET_DIR" \
  cargo check --locked --manifest-path rust/Cargo.toml \
    --workspace --all-targets --target x86_64-pc-windows-gnu

git diff --exit-code c3cf27c -- rust/Cargo.toml rust/Cargo.lock
git diff --check c3cf27c
git status --short --branch
```

## 向导实测输出

本例在临时根目录执行。`FIXTURE_PASSWORD` 通过标准输入提供。输出中的签名公钥属于一次性演练。

```sh
printf '%s\n' "$FIXTURE_PASSWORD" | "$CARGO_TARGET_DIR/release/bridge" ops init-vessel \
  --state "$DEMO/state" --git-root "$DEMO/git" --shared-root "$DEMO/shared" \
  --bind 127.0.0.1:8791 --vessel-url http://127.0.0.1:8791 \
  --local-llm-url https://model.example/v1/systemone --local-llm-model example/decision:v2 \
  --owner fixture-admin --project example-project --non-interactive
cd "$DEMO"
stat -c '%a %n' state git shared state/config.json state/clean-manifest.ed25519
```

```text
{
  "schema": "bridge-vessel-join-v1",
  "vessel_url": "http://127.0.0.1:8791",
  "intel_url": "http://127.0.0.1:8791",
  "local_llm_url": "https://model.example/v1/systemone",
  "clean_signing_key": "77e6fe812b0a86ba760374662c2135d6cbb99ad115576f5c36608edc5e1c6144",
  "projects": [
    "example-project"
  ]
}
请用 bridge members --state DIR link-token MEMBER DEVICE 为每位同事的设备单独签发 bvl_ 令牌。
700 state
700 git
700 shared
600 state/config.json
600 state/clean-manifest.ed25519
```

## 原始验收输出

<details>
<summary>Rust 工作区（退出 0）</summary>

```text
   Compiling vessel-intel v0.1.0 ($REPO/rust/vessel-intel)
   Compiling bridge-kernel v0.1.0 ($REPO/rust/kernel)
    Finished `test` profile [unoptimized + debuginfo] target(s) in 6.28s
     Running unittests src/main.rs ($CARGO_TARGET_DIR/debug/deps/bridge-b0ac9a57a6e65c22)

running 120 tests
test auth::prefix_collisions_on_legacy_node_tokens_do_not_change_their_scope ... ok
test auth::scoped_tokens_are_mutually_exclusive ... ok
test cards::tests::batch_limit ... ok
test committer::tests::only_registered_paths ... ok
test config::profile_and_database_defaults_are_explicit ... ok
test cron::tests::only_recent_results_can_be_served_while_refreshing ... ok
test data::tests::heads ... ok
test cron::tests::refresh_tries_again_if_rerun_invalidates_the_first_collection ... ok
test data::tests::stamps_and_kinds ... ok
test fleet::tests::cleans_negative_df_and_keeps_original_byte_counts ... ok
test files::tests::rel_paths ... ok
test fleet::tests::preserves_device_order_for_zero_one_four_and_nine ... ok
test http_client::tests::proxy_bypass_and_framing ... ok
test git_gate::receive::branch_acl_matrix ... ok
test kitcall::tests::b64_and_quote ... ok
test cron::tests::same_as_python ... ok
test cards::tests::no_or_broken_or_foreign_recommendation_is_none ... ok
test live::tests::malformed_job_row_does_not_hide_other_completions ... ok
test cards::tests::decide_rec_rejects_whole_batch_when_a_recommendation_changed ... ok
test cards::tests::disabled_suite_does_not_record_a_choice_or_call_the_handler ... ok
test cards::tests::annotate_backfills_fields_but_not_the_decision ... ok
test cards::tests::agent_ask_card_needs_options_and_recommendation ... ok
test ask::tests::same_as_python ... ok
test maintenance::pairing_uses_code_once_and_expires ... ok
test members::registry::invalid_repo_name_does_not_grant_the_default_repository ... ok
test cards::tests::already_decided_card_rejects_batch ... ok
test members::view::repo_alias_cannot_authorize_a_project ... ok
test live::tests::stream_drops_snapshot_when_filter_fails ... ok
test llm::tests::same_as_python ... ok
test live::tests::job_change_during_refresh_is_sampled_again ... ok
test cards::tests::view_carries_recommendation_with_label_and_why ... ok
test cards::tests::view_groups_cards_and_lists_batch_choices ... ok
test data::tests::dups_and_hosts_caches_hit_and_invalidate_on_change ... ok
test nodes::tests::guest_address_cannot_use_an_internal_nodes_longer_deadline ... ok
test live::tests::same_as_python ... ok
test nodes::tests::simultaneous_pairing_cannot_duplicate_a_device ... ok
test nodes::wire::websocket_accept_is_rfc_example ... ok
test live::tests::silent_pulse_has_a_deadline_before_its_first_sample ... ok
test ops::deployment_rejects_uncertain_busy_state ... ok
test platform::tests::local_time_and_day_start_are_consistent ... ok
test platform::tests::metadata_and_private_files_work_portably ... ok
test plugins::tests::filtered_responses_do_not_cross_identity_or_policy_stamp ... ok
test plugins::tests::fleet_decisions_and_dups_caches_hit_exact_bytes_and_invalidate_on_version_or_stamp ... ok
test cards::tests::mixed_or_unbatchable_batch_is_rejected_whole ... ok
test plugins::tests::only_current_status_generation_can_retain_responses ... ok
test plugins::tests::pending_refresh_is_scoped_to_generation_and_released_on_drop ... ok
test plugins::tests::large_responses_are_bounded_by_bytes ... ok
test pow::tests::work_ids_match_the_v4_calendar_format ... ok
test py::json_tests::http_roundtrips_duty_timestamp ... ok
test live::tests::ops_same_as_python ... ok
test py::tests::csv_like_python ... ok
test py::tests::floats_like_python ... ok
test py::tests::int_and_repr ... ok
test nodes::tests::damaged_registry_stays_intact_and_does_not_spend_code ... ok
test cards::tests::gone_stays_done_other_errors_reopen ... ok
test py::tests::lines ... ok
test py::tests::pretty_like_python ... ok
test py::tests::sha1_known ... ok
test pyup::tests::signs_both_and_unwraps ... ok
test git_gate::receive::properties::git_gate_seeded_10000 ... ok
test pyup::tests::wrong_key_is_refused ... ok
test cards::tests::fb0041_ask_close_by_id_or_ref_only_closes_ask_cards ... ok
test nodes::tests::each_pairing_reply_keeps_its_own_deadline ... ok
test registry::tests::cluster_routes_and_drop ... ok
test registry::tests::records_prefix_and_rollback ... ok
test registry::tests::live_prefixes_and_rollback ... ok
test nodes::wire::node_deadline_is_checked_before_queued_work_is_sent ... ok
test remote::tests::roles_status_discards_invalidated_and_older_samples ... ok
test remote::tests::successful_proxy_snapshot_can_be_reused_for_one_refresh_window ... ok
test registry::tests::tailscale_tiered_routes_and_proxy_net_page ... ok
test remote::tests::tailscale_parsers_and_post_enforce_tiered_safety ... ok
test remote::tests::tailscale_target_validation_blocks_flags_and_injection ... ok
test suites::tests::background_job_reports_completion_result ... ok
test summary::active_work_and_local_day ... ok
test py::json_tests::json_loads_same_as_python ... ok
test usage::tests::same_as_python ... ok
test py::tests::json_file_cache_hits_and_invalidates_immediately ... ok
test onboard::plan::matches_python_plans_and_card_text ... ok
test vessel::alerts::tests::report_strips_transport_and_blocks_six_private_categories ... ok
test vessel::clean_auth::blake2b::tests::matches_rfc_and_reference_vectors ... ok
test vessel::clean_auth::blake2b::tests::matches_coreutils_b2sum_at_block_boundaries ... ok
test cards::tests::decide_rec_applies_each_cards_own_recommendation ... ok
test nodes::tests::same_as_python ... ok
test vessel::clean_auth::tests::canonical_paths_and_blake2b_vector ... ok
test cards::tests::one_handler_failure_is_reported_and_that_card_stays_open ... ok
test suites::tests::reopening_invalidates_a_listener_that_missed_the_close ... ok
test vessel::files::tests::acl_unsafe_names_and_descriptor_boundary ... ok
test digest::tests::same_as_python ... ok
test cards::tests::batch_keep_closes_all_and_calls_handler_for_each ... ok
test records::tests::same_as_python ... ok
test py::tests::json_file_concurrent_write_during_read_never_binds_stale_value_to_latest_version ... ok
test git_gate::git_cases_match_python ... ok
test vessel::files::tests::slow_uploads_release_all_slots_and_unlink_staging ... ok
test vessel::intel_bridge::tests::token_domain_enforces_bm_and_bvl_boundaries_for_v4_routes ... ok
test vessel::join::tests::join_metadata_redacts_restricted_labels_and_host_paths ... ok
test remote::memory_write::tests::concurrent_writes_keep_every_count ... ok
test vessel::clean_auth::tests::manifest_key_is_atomic_private_and_never_follows_symlinks ... ok
test remote::memory_write::tests::same_as_python ... ok
test vessel::files::tests::bounded_streams_and_cancelled_uploads ... ok
test vessel::files::tests::multi_chunk_streaming_upload_and_download_preserves_bytes_and_eof ... ok
test vessel::files::tests::trash_manifest_describes_the_inode_that_was_moved ... ok
test vessel::files::tests::trash_rollback_collision_keeps_both_items_and_syncs_directories ... ok
test vessel::alerts::tests::fleet_view_cache_hits_exact_bytes_and_invalidates_immediately ... ok
test vessel::files::tests::trash_keeps_payload_and_durable_original_path ... ok
test cards::tests::same_as_python ... ok
test pow::tests::four_checks_use_repo_and_locked_evidence ... ok
test vessel::pod::tests::ready_tasks_use_refs_outside_the_200_branch_projection ... ok
test vessel::alerts::tests::threshold_ack_recovery_and_offline_are_distinct_incidents ... ok
test vessel::clean_auth::tests::browse_rejects_a_grant_revoked_during_projection ... ok
test git_gate::receive::git_guard_extracts_work_id_ignores_missing_db_and_blocks_escalations ... ok
test vessel::clean_auth::tests::corrupted_cleanup_index_and_boundary_versions ... ok
test live::tests::pump_reconnects_and_reaps_child ... ok
test members::web::tests::malformed_pod_input_returns_a_structured_bad_request ... ok
test vessel::pod::properties::pod_proof_state_machine_seeded_5000 ... ok
test members::web::tests::fleet_shares_published_health_but_alerts_are_member_scoped ... ok
test vessel::clean_auth::tests::default_deny_revocation_and_signed_card_lifecycle ... ok
test members::web::tests::vessel_reads_do_not_serialize_login_card_and_revocation ... ok
test vessel::clean_auth::properties::cleanup_state_machine_seeded_10000 ... ok
test members::registry::tests::loads_python_permissions_and_credentials ... ok
test live::tests::response_stream_same_as_python ... ok

test result: ok. 120 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 17.04s

     Running tests/init_vessel.rs ($CARGO_TARGET_DIR/debug/deps/init_vessel-dc5dd8629cd3c9db)

running 5 tests
test concurrent_initializers_publish_one_admin_config_and_key ... ok
test rejects_unsafe_paths_permissions_and_partial_model_configuration ... ok
test bootstraps_a_shareable_join_document_and_reuses_existing_state ... ok
test state_config_runs_vessel_apis_without_personal_runtime ... ok
test join_info_authenticates_devices_and_sessions_and_scopes_projects ... ok

test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 6.70s

     Running unittests src/lib.rs ($CARGO_TARGET_DIR/debug/deps/vessel_intel-967507b3c0fbef15)

running 42 tests
test acl::tests::authenticate_accepts_base64url_tokens_starting_with_dash_or_underscore ... ok
test guard::tests::rule1_cross_project_probe_blocks_after_403_and_confirms_multi_project_write ... ok
test guard::tests::rule3_help_form_escalates_on_second_sensitive_probe ... ok
test guard::tests::rule4_rapid_burst_enumeration_triggers_at_burst_limit_in_60s ... ok
test guard::tests::rule3_sensitive_probe_escalation_blocks_mcp_handover_help_and_git_push ... ok
test guard::tests::confirmed_header_accepts_member_identity_only_regardless_of_auth_header_casing ... ok
test guard::tests::rule2_bulk_read_then_egress_triggers_on_count_or_64k_bytes ... ok
test models::tests::cleartext_addresses_are_limited_to_loopback_lan_and_cgnat ... ok
test models::tests::rejects_malformed_or_credentialed_urls_and_invalid_models ... ok
test models::tests::unconfigured_local_model_is_unavailable_without_a_network_request ... ok
test help::tests::migration_keeps_legacy_grants_consumed_and_preserves_keys ... ok
test guard::tests::trajectory_tests::malformed_audit_flags_are_a_storage_error ... ok
test outbound::tests::concurrent_requests_leave_reusable_http_connections ... ok
test recall::tests::recall_capacity_long_run ... ignored, writes past the full 64 MiB logical quota; run explicitly
test outbound::tests::concurrent_tls_startup_shares_one_client ... ok
test guard::tests::trajectory_tests::confirmed_reads_cannot_exceed_the_hard_limit ... ok
test mcp::tests::resources_list_bytes_ignore_provider_iteration_order ... ok
test review::tests::finalize_applies_accepted_strikes_and_inserts_and_strips_comments ... ok
test review::tests::finalize_rejects_overlapping_accepted_strikes_only ... ok
test guard::tests::trajectory_tests::distinct_sensitive_surfaces_extend_the_hold_without_renewing_it ... ok
test kb::tests::title_index_repairs_partial_postings_and_discards_orphans ... ok
test bot::tests::karpo_mock_uses_systemone_choice_protocol ... ok
test guard::tests::trajectory_tests::fragment_confirmation_is_shared_by_link_and_member_and_enforced_on_egress ... ok
test kb::tests::title_index_backfills_old_rows_and_follows_project_renames ... ok
test kb::tests::repository_refresh_keeps_a_concurrent_first_write_to_the_same_path ... ok
test recall::tests::lazy_gc_expires_idle_blobs_but_keeps_work_and_shared_references ... ok
test guard::tests::trajectory_tests::dispersed_public_fixtures_are_correlated_by_actor_across_work_contexts ... ok
test kb::tests::exact_mixed_titles_beat_generic_matches_and_keep_stable_order ... ok
test bot::tests::repeated_context_reorders_equal_repository_names_canonically ... ok
test bot::tests::deepseek_mock_checks_scoped_context_deduplication_and_draft_buttons ... ok
test recall::tests::spill_inline_threshold_idempotency_and_privacy_zero_persist ... ok
test kb::tests::repository_refresh_reuses_unchanged_documents ... ok
test bot::tests::prefix_stability_across_adjacent_turns_and_large_context_autospill ... ok
test recall::tests::older_database_retains_live_pod_work_and_does_not_evict_it_to_admit_new_blobs ... ok
test guard::tests::trajectory_tests::twenty_policy_boundaries_and_normal_flow ... ok
test review::properties::batonbox_projection_seeded_5000 ... ok
test kb::tests::title_tree_ranks_over_5000_sections_and_replaces_postings ... ok
test guard::tests::open_existing_db_rejects_symlinks_sidecars_and_survives_concurrent_reopen ... ok
test bot::tests::received_paid_call_is_not_replayed_after_reopen_or_legacy_upgrade ... ok
test recall::properties::recall_writes_and_utf8_offsets_seeded_5000 ... ok
test guard::tests::trajectory_tests::concurrent_enumeration_reservations_enforce_burst_and_cooldown ... ok
test recall::tests::utf8_slicing_never_panics_on_multibyte_boundaries ... ok

test result: ok. 41 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 20.26s

     Running unittests src/main.rs ($CARGO_TARGET_DIR/debug/deps/vessel_intel-a596b6b4d00e4b79)

running 1 test
test tests::local_llm_environment_is_optional_but_requires_a_valid_pair ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

     Running tests/bench_guard.rs ($CARGO_TARGET_DIR/debug/deps/bench_guard-8305980dbc6cba9b)

running 3 tests
test guard_waits_for_a_separate_sqlite_writer ... ok
test guard_recovers_from_a_verified_snapshot_after_database_corruption ... ok
test guard_immediate_32_writers ... ok

test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 21.31s

     Running tests/chat.rs ($CARGO_TARGET_DIR/debug/deps/chat-253b48fbd282af65)

running 2 tests
test chat_isolated_per_project_thread_and_member_write_grant ... ok
test gold_card_delivers_to_assignee_and_posts_one_verified_receipt ... ok

test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.05s

     Running tests/intel.rs ($CARGO_TARGET_DIR/debug/deps/intel-7b17ddcdc15bb0da)

running 10 tests
test cli_rejects_non_utf8_arguments ... ok
test mcp_protocol_is_read_only_and_rejects_other_origins ... ok
test six_private_classes_fail_closed ... ok
test radar_rejected_links_and_untrusted_labels_leave_no_partial_rows ... ok
test reverse_link_replays_scoped_events_over_hyper_and_sse ... ok
test radar_drops_the_whole_entry_when_it_belongs_to_another_project ... ok
test mcp_acl_is_enforced_on_listing_reading_and_search ... ok
test public_skills_and_radar_inbox_have_separate_write_authority ... ok
test approved_local_embeddings_supply_semantic_hits_and_degrade_on_disconnect ... ok
test offline_fts_and_page_tree_return_ranked_project_sections ... ok

test result: ok. 10 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.04s

     Running tests/v4_inc_vessel.rs ($CARGO_TARGET_DIR/debug/deps/v4_inc_vessel-db3ea49b41f35713)

running 5 tests
test guard_cross_project_probe_and_sensitive_probe_block_subsequent_writes ... ok
test batonbox_three_action_review_finalize_link_event_and_mcp_autospill ... ok
test guard_bulk_read_and_rapid_burst_and_work_id_timeline_acl ... ok
test recall_http_and_mcp_enforce_acl_pagination_and_kb_autospill ... ok
test guard_p0_p1_security_hardening_regressions ... ok

test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 9.93s

   Doc-tests vessel_intel

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
```

</details>

<details>
<summary>额外容量压力测试（退出 0）</summary>

```text
   Compiling vessel-intel v0.1.0 ($REPO/rust/vessel-intel)
    Finished `test` profile [unoptimized + debuginfo] target(s) in 3.14s
     Running unittests src/lib.rs ($CARGO_TARGET_DIR/debug/deps/vessel_intel-785c7bfc745a04bb)

running 1 test
Recall 768 concurrent writes in 55.049454427s; retained 630 rows and 67063738 logical bytes
test recall::tests::recall_capacity_long_run ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 41 filtered out; finished in 58.38s
```

</details>

<details>
<summary>Linux release 构建及复核（各退出 0）</summary>

```text
   Compiling proc-macro2 v1.0.107
   Compiling quote v1.0.47
   Compiling unicode-ident v1.0.27
   Compiling libc v0.2.191
   Compiling stable_deref_trait v1.2.1
   Compiling shlex v2.0.1
   Compiling find-msvc-tools v0.1.16
   Compiling version_check v0.9.5
   Compiling bytes v1.12.2
   Compiling typenum v1.20.1
   Compiling serde_core v1.0.229
   Compiling pin-project-lite v0.2.18
   Compiling itoa v1.0.19
   Compiling cfg-if v1.0.5
   Compiling smallvec v1.16.6
   Compiling futures-core v0.3.34
   Compiling subtle v2.6.1
   Compiling foldhash v0.2.0
   Compiling serde v1.0.229
   Compiling once_cell v1.21.4
   Compiling utf_types v1.0.0
   Compiling litemap v0.8.3
   Compiling writeable v0.6.4
   Compiling httparse v1.10.1
   Compiling zeroize v1.9.2
   Compiling memchr v2.8.3
   Compiling icu_normalizer_data v2.4.0
   Compiling icu_properties_data v2.4.0
   Compiling rustls-pki-types v1.15.1
   Compiling cc v1.12.0
   Compiling futures-task v0.3.34
   Compiling equivalent v1.0.3
   Compiling slab v0.4.12
   Compiling hashbrown v0.17.2
   Compiling tower-service v0.3.3
   Compiling try-lock v0.2.5
   Compiling generic-array v0.14.7
   Compiling untrusted v0.9.0
   Compiling tracing-core v0.1.36
   Compiling httpdate v1.0.3
   Compiling vcpkg v0.2.15
   Compiling utf8_iter v1.1.0
   Compiling want v0.3.2
   Compiling zmij v1.0.23
   Compiling atomic-waker v1.1.2
   Compiling percent-encoding v2.3.2
   Compiling rustls v0.23.46
   Compiling pkg-config v0.3.34
   Compiling futures-channel v0.3.34
   Compiling tower-layer v0.3.3
   Compiling regex-syntax v0.8.12
   Compiling serde_json v1.0.154
   Compiling sync_wrapper v1.0.2
   Compiling form_urlencoded v1.2.2
   Compiling mime v0.3.18
   Compiling openssl-probe v0.2.2
   Compiling ryu v1.0.23
   Compiling cpufeatures v0.2.17
   Compiling matchit v0.8.4
   Compiling fallible-streaming-iterator v0.1.9
   Compiling fallible-iterator v0.3.0
   Compiling crc32fast v1.5.6
   Compiling bitflags v2.13.2
   Compiling adler2 v2.0.1
   Compiling rustls-native-certs v0.8.5
   Compiling simd-adler32 v0.3.10
   Compiling winnow v0.7.15
   Compiling toml_write v0.1.2
   Compiling http v1.5.0
   Compiling aho-corasick v1.1.5
   Compiling tracing v0.1.44
   Compiling bit-vec v0.8.0
   Compiling miniz_oxide v0.9.1
   Compiling bridge-kernel v0.1.0 ($REPO/rust/kernel)
   Compiling syn v3.0.10
   Compiling ipnet v2.12.2
   Compiling bit-set v0.8.0
   Compiling indexmap v2.14.2
   Compiling hashlink v0.12.2
   Compiling flate2 v1.1.11
   Compiling errno v0.3.15
   Compiling mio v1.2.5
   Compiling socket2 v0.6.5
   Compiling getrandom v0.2.17
   Compiling rtoolbox v0.0.6
   Compiling crypto-common v0.1.7
   Compiling block-buffer v0.10.4
   Compiling inout v0.1.4
   Compiling ring v0.17.14
   Compiling libsqlite3-sys v0.40.0
   Compiling signal-hook-registry v1.4.8
   Compiling rpassword v7.5.4
   Compiling cipher v0.4.4
   Compiling digest v0.10.7
   Compiling salsa20 v0.10.2
   Compiling sha2 v0.10.9
   Compiling hmac v0.12.1
   Compiling http-body v1.1.0
   Compiling pbkdf2 v0.12.2
   Compiling http-body-util v0.1.5
   Compiling scrypt v0.11.0
   Compiling axum-core v0.5.6
   Compiling regex-automata v0.4.19
   Compiling serde_path_to_error v0.1.20
   Compiling synstructure v0.14.0
   Compiling zerofrom-derive v0.1.8
   Compiling yoke-derive v0.8.4
   Compiling zerovec-derive v0.11.7
   Compiling displaydoc v0.2.7
   Compiling serde_derive v1.0.229
   Compiling tokio-macros v2.7.2
   Compiling futures-macro v0.3.34
   Compiling tokio v1.54.1
   Compiling regex v1.13.2
   Compiling fancy-regex v0.20.2
   Compiling futures-util v0.3.34
   Compiling zerofrom v0.1.8
   Compiling yoke v0.8.4
   Compiling zerovec v0.11.9
   Compiling zerotrie v0.2.5
   Compiling tinystr v0.8.5
   Compiling potential_utf v0.1.6
   Compiling icu_collections v2.4.0
   Compiling icu_locale_core v2.4.0
   Compiling icu_provider v2.4.0
   Compiling serde_urlencoded v0.7.1
   Compiling toml_datetime v0.6.11
   Compiling serde_spanned v0.6.9
   Compiling toml_edit v0.22.27
   Compiling icu_normalizer v2.4.0
   Compiling icu_properties v2.4.0
   Compiling idna_adapter v1.2.2
   Compiling idna v1.1.0
   Compiling url v2.5.8
   Compiling toml v0.8.23
   Compiling hyper v1.13.0
   Compiling tower v0.5.3
   Compiling rustls-webpki v0.103.16
   Compiling hyper-util v0.1.21
   Compiling axum v0.8.9
   Compiling tokio-rustls v0.26.6
   Compiling hyper-rustls v0.27.10
   Compiling rusqlite v0.43.0
   Compiling vessel-intel v0.1.0 ($REPO/rust/vessel-intel)
    Finished `release` profile [optimized] target(s) in 1m 13s

    Finished `release` profile [optimized] target(s) in 0.07s
```

</details>

<details>
<summary>bridge selftest（退出 0）</summary>

```text
隔离个人实例通过：状态、访问门、扫码、套件启停、SSE、审批卡重启与关闭
隔离舰艇实例通过：显式 profile、舰队、个人路由拒绝、成员和会话撤销
```

</details>

<details>
<summary>默认布局演练（退出 0）</summary>

```text
template and signing-key validation: 51 checks passed
SIGKILL to ready 10.05s (template delay 10s)
cold restore, automatic restart, B-tier APIs and inverse isolation: 45 checks passed
Vessel deployment dry run: 96 checks passed in 13.91s
```

</details>

<details>
<summary>自定义 CIDR 和目录演练（退出 0）</summary>

```text
template and signing-key validation: 51 checks passed
SIGKILL to ready 10.10s (template delay 10s)
cold restore, automatic restart, B-tier APIs and inverse isolation: 45 checks passed
Vessel deployment dry run: 96 checks passed in 12.88s
```

</details>

<details>
<summary>TrendRadar feeder（退出 0）</summary>

```text
test_ambiguous_json_keys_are_rejected_before_delivery (test_feeder.FeederTest.test_ambiguous_json_keys_are_rejected_before_delivery) ... ok
test_cli_delivers_once_and_never_follows_redirects (test_feeder.FeederTest.test_cli_delivers_once_and_never_follows_redirects) ... ok
test_fingerprints_drop_entire_entry_before_truncation (test_feeder.FeederTest.test_fingerprints_drop_entire_entry_before_truncation) ... ok
test_malformed_and_nested_private_metadata_never_reach_the_inbox (test_feeder.FeederTest.test_malformed_and_nested_private_metadata_never_reach_the_inbox) ... ok
test_notification_standalone_export_and_unrecognized_shape (test_feeder.FeederTest.test_notification_standalone_export_and_unrecognized_shape) ... ok
test_offline_retry_is_bounded_and_keeps_the_same_first_batch (test_feeder.FeederTest.test_offline_retry_is_bounded_and_keeps_the_same_first_batch) ... ok
test_private_paths_credentials_and_inner_links_fail_closed (test_feeder.FeederTest.test_private_paths_credentials_and_inner_links_fail_closed) ... ok
test_public_allowlist_html_time_and_deduplication (test_feeder.FeederTest.test_public_allowlist_html_time_and_deduplication) ... ok

----------------------------------------------------------------------
Ran 8 tests in 0.679s

OK
```

</details>

<details>
<summary>Windows GNU 环境检查（退出 101）</summary>

```text
   Compiling proc-macro2 v1.0.107
   Compiling quote v1.0.47
   Compiling unicode-ident v1.0.27
    Checking windows-link v0.2.1
   Compiling find-msvc-tools v0.1.16
    Checking stable_deref_trait v1.2.1
   Compiling version_check v0.9.5
    Checking bytes v1.12.2
    Checking itoa v1.0.19
   Compiling serde_core v1.0.229
    Checking pin-project-lite v0.2.18
    Checking typenum v1.20.1
    Checking cfg-if v1.0.5
    Checking smallvec v1.16.6
    Checking futures-core v0.3.34
    Checking foldhash v0.2.0
    Checking subtle v2.6.1
   Compiling serde v1.0.229
    Checking litemap v0.8.3
    Checking writeable v0.6.4
    Checking utf_types v1.0.0
    Checking once_cell v1.21.4
   Compiling icu_properties_data v2.4.0
    Checking zeroize v1.9.2
   Compiling httparse v1.10.1
    Checking windows-sys v0.61.2
    Checking memchr v2.8.3
   Compiling icu_normalizer_data v2.4.0
    Checking getrandom v0.2.17
    Checking untrusted v0.9.0
   Compiling libc v0.2.191
    Checking hashbrown v0.17.2
   Compiling cc v1.12.0
    Checking futures-task v0.3.34
    Checking rustls-pki-types v1.15.1
    Checking tower-service v0.3.3
    Checking equivalent v1.0.3
    Checking slab v0.4.12
    Checking try-lock v0.2.5
    Checking tracing-core v0.1.36
    Checking utf8_iter v1.1.0
   Compiling rustls v0.23.46
    Checking atomic-waker v1.1.2
   Compiling vcpkg v0.2.15
   Compiling pkg-config v0.3.34
    Checking want v0.3.2
    Checking httpdate v1.0.3
    Checking percent-encoding v2.3.2
   Compiling zmij v1.0.23
    Checking futures-channel v0.3.34
   Compiling serde_json v1.0.154
    Checking regex-syntax v0.8.12
    Checking sync_wrapper v1.0.2
   Compiling generic-array v0.14.7
    Checking tower-layer v0.3.3
    Checking form_urlencoded v1.2.2
    Checking mime v0.3.18
    Checking ryu v1.0.23
    Checking cpufeatures v0.2.17
    Checking http v1.5.0
    Checking bitflags v2.13.2
    Checking fallible-iterator v0.3.0
    Checking fallible-streaming-iterator v0.1.9
    Checking matchit v0.8.4
   Compiling crc32fast v1.5.6
    Checking bit-vec v0.8.0
    Checking simd-adler32 v0.3.10
    Checking tracing v0.1.44
    Checking winnow v0.7.15
    Checking toml_write v0.1.2
    Checking adler2 v2.0.1
   Compiling bridge-kernel v0.1.0 ($REPO/rust/kernel)
    Checking aho-corasick v1.1.5
    Checking shlex v2.0.1
    Checking ipnet v2.12.2
    Checking indexmap v2.14.2
    Checking hashlink v0.12.2
    Checking miniz_oxide v0.9.1
    Checking bit-set v0.8.0
   Compiling syn v3.0.10
    Checking http-body v1.1.0
    Checking http-body-util v0.1.5
    Checking flate2 v1.1.11
    Checking crypto-common v0.1.7
    Checking block-buffer v0.10.4
    Checking inout v0.1.4
    Checking cipher v0.4.4
    Checking axum-core v0.5.6
    Checking digest v0.10.7
    Checking salsa20 v0.10.2
    Checking sha2 v0.10.9
    Checking hmac v0.12.1
    Checking pbkdf2 v0.12.2
    Checking scrypt v0.11.0
   Compiling ring v0.17.14
   Compiling libsqlite3-sys v0.40.0
    Checking regex-automata v0.4.19
    Checking serde_path_to_error v0.1.20
warning: libsqlite3-sys@0.40.0: Compiler family detection failed due to error: ToolNotFound: failed to find tool "x86_64-w64-mingw32-gcc": No such file or directory (os error 2)
warning: libsqlite3-sys@0.40.0: Compiler family detection failed due to error: ToolNotFound: failed to find tool "x86_64-w64-mingw32-gcc": No such file or directory (os error 2)
error: failed to run custom build command for `libsqlite3-sys v0.40.0`

Caused by:
  process didn't exit successfully: `$CARGO_TARGET_DIR/debug/build/libsqlite3-sys-731d9f3a5cc532b9/build-script-build` (exit status: 1)
  --- stdout
  cargo:rerun-if-env-changed=LIBSQLITE3_SYS_USE_PKG_CONFIG
  cargo:include=$CARGO_HOME/registry/src/index.crates.io-1949cf8c6b5b557f/libsqlite3-sys-0.40.0/sqlite3
  cargo:rerun-if-changed=sqlite3/sqlite3.c
  cargo:rerun-if-changed=sqlite3/wasm32-wasi-vfs.c
  cargo:rerun-if-env-changed=SQLITE_MAX_VARIABLE_NUMBER
  cargo:rerun-if-env-changed=SQLITE_MAX_EXPR_DEPTH
  cargo:rerun-if-env-changed=SQLITE_MAX_COLUMN
  cargo:rerun-if-env-changed=LIBSQLITE3_FLAGS
  cargo:rerun-if-env-changed=CC_FORCE_DISABLE
  CC_FORCE_DISABLE = None
  cargo:rerun-if-env-changed=CC_x86_64-pc-windows-gnu
  CC_x86_64-pc-windows-gnu = None
  cargo:rerun-if-env-changed=CC_x86_64_pc_windows_gnu
  CC_x86_64_pc_windows_gnu = None
  cargo:rerun-if-env-changed=TARGET_CC
  TARGET_CC = None
  cargo:rerun-if-env-changed=CC
  CC = None
  cargo:rerun-if-env-changed=CROSS_COMPILE
  CROSS_COMPILE = None
  cargo:rerun-if-env-changed=CC_ENABLE_DEBUG_OUTPUT
  cargo:warning=Compiler family detection failed due to error: ToolNotFound: failed to find tool "x86_64-w64-mingw32-gcc": No such file or directory (os error 2)
  cargo:rerun-if-env-changed=CPATH
  cargo:rerun-if-env-changed=C_INCLUDE_PATH
  cargo:rerun-if-env-changed=CPLUS_INCLUDE_PATH
  cargo:rerun-if-env-changed=OBJC_INCLUDE_PATH
  cargo:rerun-if-env-changed=OBJCPLUS_INCLUDE_PATH
  cargo:rerun-if-env-changed=COMPILER_PATH
  cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH
  cargo:rerun-if-env-changed=GCC_EXEC_PREFIX
  cargo:rerun-if-env-changed=CRATE_CC_NO_DEFAULTS
  CRATE_CC_NO_DEFAULTS = None
  cargo:rerun-if-env-changed=CC_ENABLE_DEBUG_OUTPUT
  cargo:warning=Compiler family detection failed due to error: ToolNotFound: failed to find tool "x86_64-w64-mingw32-gcc": No such file or directory (os error 2)
  CRATE_CC_NO_DEFAULTS = None
  cargo:rerun-if-env-changed=CPPFLAGS
  CPPFLAGS = None
  cargo:rerun-if-env-changed=TARGET_CPPFLAGS
  TARGET_CPPFLAGS = None
  cargo:rerun-if-env-changed=CPPFLAGS_x86_64_pc_windows_gnu
  CPPFLAGS_x86_64_pc_windows_gnu = None
  cargo:rerun-if-env-changed=CPPFLAGS_x86_64-pc-windows-gnu
  CPPFLAGS_x86_64-pc-windows-gnu = None
  cargo:rerun-if-env-changed=CFLAGS
  CFLAGS = None
  cargo:rerun-if-env-changed=TARGET_CFLAGS
  TARGET_CFLAGS = None
  cargo:rerun-if-env-changed=CFLAGS_x86_64_pc_windows_gnu
  CFLAGS_x86_64_pc_windows_gnu = None
  cargo:rerun-if-env-changed=CFLAGS_x86_64-pc-windows-gnu
  CFLAGS_x86_64-pc-windows-gnu = None
  CPPFLAGS = None
  TARGET_CPPFLAGS = None
  CPPFLAGS_x86_64_pc_windows_gnu = None
  CPPFLAGS_x86_64-pc-windows-gnu = None
  CFLAGS = None
  TARGET_CFLAGS = None
  CFLAGS_x86_64_pc_windows_gnu = None
  CFLAGS_x86_64-pc-windows-gnu = None

  --- stderr


  error occurred in cc-rs: failed to find tool "x86_64-w64-mingw32-gcc": No such file or directory (os error 2)


warning: build failed, waiting for other jobs to finish...
warning: ring@0.17.14: Compiler family detection failed due to error: ToolNotFound: failed to find tool "x86_64-w64-mingw32-gcc": No such file or directory (os error 2)
warning: ring@0.17.14: Compiler family detection failed due to error: ToolNotFound: failed to find tool "x86_64-w64-mingw32-gcc": No such file or directory (os error 2)
warning: ring@0.17.14: Compiler family detection failed due to error: ToolNotFound: failed to find tool "x86_64-w64-mingw32-gcc": No such file or directory (os error 2)
warning: ring@0.17.14: Compiler family detection failed due to error: ToolNotFound: failed to find tool "x86_64-w64-mingw32-gcc": No such file or directory (os error 2)
error: failed to run custom build command for `ring v0.17.14`

Caused by:
  process didn't exit successfully: `$CARGO_TARGET_DIR/debug/build/ring-546147be5457be71/build-script-build` (exit status: 1)
  --- stdout
  cargo:rerun-if-env-changed=CARGO_MANIFEST_DIR
  cargo:rerun-if-env-changed=CARGO_PKG_NAME
  cargo:rerun-if-env-changed=CARGO_PKG_VERSION_MAJOR
  cargo:rerun-if-env-changed=CARGO_PKG_VERSION_MINOR
  cargo:rerun-if-env-changed=CARGO_PKG_VERSION_PATCH
  cargo:rerun-if-env-changed=CARGO_PKG_VERSION_PRE
  cargo:rerun-if-env-changed=CARGO_MANIFEST_LINKS
  cargo:rerun-if-env-changed=RING_PREGENERATE_ASM
  cargo:rerun-if-env-changed=OUT_DIR
  cargo:rerun-if-env-changed=CARGO_CFG_TARGET_ARCH
  cargo:rerun-if-env-changed=CARGO_CFG_TARGET_OS
  cargo:rerun-if-env-changed=CARGO_CFG_TARGET_ENV
  cargo:rerun-if-env-changed=CARGO_CFG_TARGET_ENDIAN
  cargo:rerun-if-env-changed=CC_x86_64-pc-windows-gnu
  CC_x86_64-pc-windows-gnu = None
  cargo:rerun-if-env-changed=CC_x86_64_pc_windows_gnu
  CC_x86_64_pc_windows_gnu = None
  cargo:rerun-if-env-changed=TARGET_CC
  TARGET_CC = None
  cargo:rerun-if-env-changed=CC
  CC = None
  cargo:rerun-if-env-changed=CROSS_COMPILE
  CROSS_COMPILE = None
  cargo:rerun-if-env-changed=CC_ENABLE_DEBUG_OUTPUT
  cargo:warning=Compiler family detection failed due to error: ToolNotFound: failed to find tool "x86_64-w64-mingw32-gcc": No such file or directory (os error 2)
  cargo:rerun-if-env-changed=CPATH
  cargo:rerun-if-env-changed=C_INCLUDE_PATH
  cargo:rerun-if-env-changed=CPLUS_INCLUDE_PATH
  cargo:rerun-if-env-changed=OBJC_INCLUDE_PATH
  cargo:rerun-if-env-changed=OBJCPLUS_INCLUDE_PATH
  cargo:rerun-if-env-changed=COMPILER_PATH
  cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH
  cargo:rerun-if-env-changed=GCC_EXEC_PREFIX
  cargo:rerun-if-env-changed=CRATE_CC_NO_DEFAULTS
  CRATE_CC_NO_DEFAULTS = None
  cargo:rerun-if-env-changed=CC_ENABLE_DEBUG_OUTPUT
  cargo:warning=Compiler family detection failed due to error: ToolNotFound: failed to find tool "x86_64-w64-mingw32-gcc": No such file or directory (os error 2)
  CRATE_CC_NO_DEFAULTS = None
  cargo:rerun-if-env-changed=CPPFLAGS
  CPPFLAGS = None
  cargo:rerun-if-env-changed=TARGET_CPPFLAGS
  TARGET_CPPFLAGS = None
  cargo:rerun-if-env-changed=CPPFLAGS_x86_64_pc_windows_gnu
  CPPFLAGS_x86_64_pc_windows_gnu = None
  cargo:rerun-if-env-changed=CPPFLAGS_x86_64-pc-windows-gnu
  CPPFLAGS_x86_64-pc-windows-gnu = None
  cargo:rerun-if-env-changed=CFLAGS
  CFLAGS = None
  cargo:rerun-if-env-changed=TARGET_CFLAGS
  TARGET_CFLAGS = None
  cargo:rerun-if-env-changed=CFLAGS_x86_64_pc_windows_gnu
  CFLAGS_x86_64_pc_windows_gnu = None
  cargo:rerun-if-env-changed=CFLAGS_x86_64-pc-windows-gnu
  CFLAGS_x86_64-pc-windows-gnu = None
  CPPFLAGS = None
  TARGET_CPPFLAGS = None
  CPPFLAGS_x86_64_pc_windows_gnu = None
  CPPFLAGS_x86_64-pc-windows-gnu = None
  CFLAGS = None
  TARGET_CFLAGS = None
  CFLAGS_x86_64_pc_windows_gnu = None
  CFLAGS_x86_64-pc-windows-gnu = None
  cargo:warning=Compiler family detection failed due to error: ToolNotFound: failed to find tool "x86_64-w64-mingw32-gcc": No such file or directory (os error 2)
  cargo:warning=Compiler family detection failed due to error: ToolNotFound: failed to find tool "x86_64-w64-mingw32-gcc": No such file or directory (os error 2)

  --- stderr


  error occurred in cc-rs: failed to find tool "x86_64-w64-mingw32-gcc": No such file or directory (os error 2)
```

</details>

## 交付核对

依赖清单的 `git diff` 输出为空，退出码为 0。暂存报告后对比基线，扫描新增行及改动的完整部署和配置模板。地址按 RFC 1918、CGNAT、链路本地和 IPv6 私网范围识别。账号和主机名按运行环境及已知私有标识检查。输出只保留命中计数。

```text
scope: added lines plus complete modified deployment and configuration templates
outside_allowlist=0
dependency_manifest_changes=0
private_networks=0
local_user_or_host_identifiers=0
host_storage_paths=0
credential_shaped_literals=0
```

<details>
<summary>Git 推送预演（退出 0）</summary>

```text
[ECC pre-push] No supported checks found in this repository. Skipping.
To $ORIGIN
*	HEAD:refs/heads/feat/oss-lan-vessel-init	[new branch]
Done
```

</details>

推送预演指向专题分支。验收报告提交后，用下面的命令发布并核对本地和远端提交一致。

```sh
git push -u origin HEAD:refs/heads/feat/oss-lan-vessel-init
git rev-parse HEAD
git ls-remote --exit-code origin refs/heads/feat/oss-lan-vessel-init
git status --short --branch
```
