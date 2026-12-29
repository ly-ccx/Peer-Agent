use super::*;
use serde_json::{Value, json};

#[test]
fn projection_preserves_all_wire_fields_and_unsigned_totals() {
    for total in [5_000_000_000, u64::MAX] {
        let payload = json!({"schemaVersion":1,"generation":3,"snapshotSeq":88,"logicalConversationId":"l","segmentNo":2,"sourceWatermarks":{"rail":6},"items":[],"attempts":[],"rail":[],"actions":[],"tombstones":["attempt:a"],"nextCursor":"next","resetRequired":true,"archivedTotal":total,"hasMoreArchived":true,"nextArchivedCursor":"old"});
        let p: projection::ReadProjectionV1Response =
            serde_json::from_value(payload.clone()).unwrap();
        assert_eq!(p.archived_total, Some(total));
        assert_eq!(payload.as_object().unwrap().len(), 16);
        assert_eq!(json!(p), payload);
    }
    let request = json!({"workspaceId":"w","botId":"b","logicalConversationId":"l","locale":"en","limit":512,"cursor":"ordered:v1:1","afterSeq":5});
    assert_eq!(
        json!(
            serde_json::from_value::<projection::ReadProjectionV1Request>(request.clone()).unwrap()
        ),
        request
    );
}
#[test]
fn attachment_and_runtime_identity() {
    for key in ["size", "sizeBytes"] {
        let a: wire::Attachment =
            serde_json::from_value(json!({"id":"a","name":"attachment",key:123})).unwrap();
        assert_eq!(json!(a)["sizeBytes"], 123);
        assert!(json!(a).get("size").is_none());
    }
    let unknown: wire::Attachment =
        serde_json::from_value(json!({"id":"a","name":"attachment"})).unwrap();
    assert_eq!(unknown.size_bytes.0, None);
    assert!(json!(unknown).get("sizeBytes").is_none());
    let identity: RuntimeIdentity = serde_json::from_value(
        json!({"manifestId":"opencode","runtimeKind":"acp","instanceId":"local_2"}),
    )
    .unwrap();
    assert_eq!(identity.kind, "acp");
    assert_eq!(identity.manifest_id.as_deref(), Some("opencode"));
    assert_eq!(identity.instance_id.as_deref(), Some("local_2"));
    assert!(serde_json::from_value::<RuntimeIdentity>(json!({"manifestId":"acp"})).is_err());
}
#[test]
fn lifecycle_and_accounting_are_not_inferred_from_display() {
    use EntityLifecycle::*;
    assert_eq!(
        ["working", "running", "active", "in_progress", "queued", ""].map(EntityLifecycle::from),
        [Working, Running, Active, InProgress, Queued, Unknown]
    );
    assert_eq!(Queued.occupies_attempt_slot(), Some(false));
    assert_eq!(Working.occupies_attempt_slot(), None);
    assert_eq!(Running.occupies_attempt_slot(), Some(true));
    for key in ["cachedInputTokens", "cacheReadTokens", "cachedReadTokens"] {
        let mut usage:NormalizedTokenUsage=serde_json::from_value(json!({"inputTokens":120,key:90,"cacheWriteTokens":10,"accountingMode":"includesCache"})).unwrap();
        assert_eq!(usage.uncached_input(), Some(20));
        usage.input_tokens = Some(20);
        assert_eq!(usage.uncached_input(), None);
        usage.accounting_mode = AccountingMode::ExcludesCache;
        assert_eq!(usage.uncached_input(), Some(20));
    }
    let absent: NormalizedTokenUsage = serde_json::from_value(json!({})).unwrap();
    assert_eq!(
        (absent.cache_read_tokens, absent.cache_write_tokens),
        (None, None)
    );
}
#[test]
fn group_versions() {
    assert!(
        serde_json::from_value::<wire::GroupWindow>(json!({"ok":true,"events":[],"latestSeq":7}))
            .is_err()
    );
    for rev in [
        ExpectedRevision::Omitted,
        ExpectedRevision::Null,
        ExpectedRevision::Revision(1),
        ExpectedRevision::Revision(2),
    ] {
        let req = GroupBoundary {
            group_chat_id: "g".into(),
            operation_id: "op".into(),
            expected_revision: rev,
        };
        let wire = json!(req);
        assert_eq!(wire.get("expectedRevision").is_none(), rev.omitted());
        assert_eq!(serde_json::from_value::<GroupBoundary>(wire).unwrap(), req);
    }
    let notice: GroupChanged = serde_json::from_value(json!({"groupId":"g"})).unwrap();
    assert_eq!(json!(notice), json!({"groupChatId":"g"}));
}

fn example(name: &str) -> Value {
    // Minimal, non-secret examples, canonicalized by the serializer. Check key casing
    // and that canonical serialization remains stable on a second wire crossing.
    match name {
        "Vec<ConversationMeta>" => json!([{"id":"c","title":"Conversation"}]),
        "Vec<Provider>" => json!([{"id":"model","model":"test","groupId":"g"}]),
        "Vec<crate::model_catalog::ModelCatalogEntry>" => {
            json!([{"providerId":"g","modelId":"m","displayName":"Model","supportsTools":true,"supportsFastMode":false,"supportedReasoningEfforts":["auto"],"defaultReasoningEffort":"auto","available":true}])
        }
        "Vec<McpCapability>" => {
            json!([{"capabilityId":"test","name":"demo","inputSchema":{"type":"object"}}])
        }
        "InstalledServers" => {
            json!([{"id":"m","tools":[{"name":"scan","inputSchema":{"type":"object"}}]}])
        }
        "Vec<InstalledSkill>" => json!([{"id":"skill","enabled":true}]),
        "Option<OAuthEvent>" => json!(null),
        "ProviderTest" => json!({"success":true,"latencyMs":20}),
        "ModelsResult" => json!({"success":true,"models":[{"id":"model"}]}),
        "Provider" => json!({"id":"p","authMethod":"api_key"}),
        "McpConnection" => json!({"ok":true,"state":"connected","success":true,"view":{"id":"m"}}),
        "McpServer" => json!({"id":"m","enabled":true}),
        "SkillPage" => json!({"items":[{"name":"Test"}],"total":1}),
        "BudgetView" => {
            json!({"revision":"r","periodKey":"2026-12","config":{"monthlyLimitUsd":"20"}})
        }
        "BudgetSaved" => json!({"revision":"r"}),
        "EmergencyStopped" => {
            json!({"ok":true,"stopGeneration":4,"quiesced":true,"elapsedMs":1.25,"budgetMet":true})
        }
        "DeveloperDiagnostics" => {
            json!({"dataHome":"test","serverVersion":"1","classicCore":{"enabled":true,"active":true}})
        }
        "RoutingState" => {
            json!({"routing":{"tiers":{},"roles":{"project_agent":{"mode":"tier","tier":"fast"},"session_worker":{"mode":"tier","tier":"strong"},"explorer":{"mode":"tier","tier":"economy"},"verifier":{"mode":"tier","tier":"strong"},"visual_verifier":{"mode":"tier","tier":"vision"},"memory_curator":{"mode":"tier","tier":"economy"},"objective_probe":{"mode":"tier","tier":"economy"},"compactor":{"mode":"tier","tier":"economy"}},"verifierPreferDifferentFamily":true},"providers":[],"singleModel":true,"runtimes":[{"instanceId":"local:peer","manifestId":"peer","displayName":"Peer Core","kind":"peer","ready":false,"subtitle":"Peer","models":[]},{"instanceId":"codex-default","manifestId":"codex","displayName":"Codex CLI","kind":"codex","ready":false,"probing":true,"subtitle":"OpenAI Codex CLI","supportsWorker":true,"supportsDirect":true,"models":[{"id":"default","label":"Engine default","family":"openai","supportsVision":false}]},{"instanceId":"opencode-default","manifestId":"opencode","displayName":"OpenCode","kind":"acp","ready":false,"probing":true,"subtitle":"OpenCode ACP agent","supportsWorker":true,"supportsDirect":true,"models":[{"id":"default","label":"Engine default","family":"opencode","supportsVision":false}]},{"instanceId":"cursor-agent-default","manifestId":"cursor_agent","displayName":"Cursor Agent","kind":"acp","ready":false,"probing":true,"subtitle":"Cursor CLI ACP agent","supportsWorker":true,"supportsDirect":true,"models":[{"id":"default","label":"Engine default","family":"cursor_agent","supportsVision":false}]},{"instanceId":"antigravity-acp-default","manifestId":"antigravity_acp","displayName":"Google Antigravity","kind":"acp","ready":false,"probing":true,"subtitle":"Google’s AI coding agent","supportsWorker":true,"supportsDirect":true,"models":[{"id":"default","label":"Engine default","family":"antigravity_acp","supportsVision":false}]}]})
        }
        "SessionLocale" => json!({"locale":"en-US","sessionId":"s"}),
        "BotSearch" => json!({"ok":true,"items":[],"hits":[{"messageId":"m"}]}),
        "RemoteStatus" => json!({"ok":true,"enabled":true,"revision":1,"hostId":"h"}),
        "PairingOffer" => {
            json!({"ok":true,"pairingId":"p","expiresAtMs":5000,"ttlMs":50,"candidateEndpoints":[],"uri":"test","qr":"test"})
        }
        "DeviceList" => json!({"ok":true,"revision":1,"hostId":"h","devices":[]}),
        "DeviceRevoked" => {
            json!({"ok":true,"deviceId":"d","revoked":true,"relayCleanupPending":false})
        }
        "RoutinePage" => json!({"items":[],"snapshotRevision":"v"}),
        "RoutineState" => {
            json!({"globallyPaused":false,"activeRunIds":[],"activeCount":0,"recentRuns":[],"updatedAt":"2026-12-21T14:05:33.300072+00:00","ok":true})
        }
        "crate::runtime_manifest::RuntimeInstancesProbeResult" => json!({"revision":1,"probes":[]}),
        "crate::runtime_manifest::RuntimeInstanceMutationResult" => {
            json!({"revision":1,"defaultInstanceId":"i","defaultChanged":true})
        }
        "crate::runtime_manifest::RuntimeInstanceUpsertResult" => {
            json!({"revision":2,"defaultInstanceId":"peer","instance":{"instanceId":"i","manifestId":"codex","displayName":"Codex","enabled":true,"authMode":"byos","idleReleaseMinutes":5,"builtin":false,"createdAt":"2026-01-01T00:00:00Z","updatedAt":"2026-01-01T00:00:00Z"}})
        }
        "crate::runtime_manifest::RuntimePoolReleaseResult" => {
            json!({"releasedCount":1,"skippedBusyCount":0})
        }
        "crate::runtime_manifest::RuntimePoolStatus" => json!({"slots":[]}),
        "ProbeResult" => {
            json!({"kind":"peer","instanceId":"local:peer","version":"0.2.0-rc.1","protocol":"peer","capabilities":{"supportsDirectChat":true,"supportsPersistentThread":true,"supportsMidTurnSteer":true,"supportsApprovalBridge":"host","supportsMcpPassthrough":true,"supportsBrowserNative":true,"supportsResume":true,"supportsCancel":true,"supportsPreDispatchRoundLimit":true,"supportsProcessTreeContainment":true,"supportsImageInput":true,"quotaSource":"combined","models":[],"efforts":[]},"diagnostic":null,"admissionBlockers":[],"admitted":true})
        }
        "HookLayers" => {
            json!({"revision":1,"source":"built_in_policy","layers":[{"source":"global_read_only","rules":[{"phase":"pre_dispatch","id":"dispatch_identity"},{"phase":"pre_tool_use","id":"sensitive_path_protection"},{"phase":"pre_tool_use","id":"destructive_command"},{"phase":"post_tool_use","id":"settled_output_scan"},{"phase":"pre_commit","id":"commit_gate_and_scan"},{"phase":"pre_handoff","id":"handoff_scan"}]},{"source":"workspace_reviewed","rules":[]},{"source":"bot_policy","rules":[]}]})
        }
        "SandboxReport" => {
            json!({"platform":"macos","scope":"platform_probe","probe":{"availability":{"partial_or_unavailable":{"reason":"seatbelt_single_process_only"}},"passed":["writable_roots","outside_write","symlink_write","sensitive_read","environment","direct_network","fork_denied","timeout","cancel"],"cancel_stop_micros":900},"managedShell":{"available":false,"denialReason":"runtime_sandbox_unavailable"},"claudeShell":{"enabled":false,"denialReason":"runtime_sandbox_unavailable","checks":{"permissionTier":{"verified":true,"denialReason":null},"kernelSandbox":{"verified":false,"denialReason":"runtime_sandbox_unavailable"},"worktree":{"verified":false,"denialReason":"runtime_scope_unverified"},"privatePreToolUse":{"verified":false,"denialReason":"runtime_private_hook_unavailable"},"egress":{"verified":false,"denialReason":"runtime_egress_unverified"},"gatewayAndLaunchTicket":{"verified":false,"credentialIsolation":{"verified":false,"denialReason":"runtime_gateway_isolation_unverified"},"singleUseLaunchTicket":{"verified":false,"denialReason":"runtime_shell_entry_unverified"}}}}})
        }
        "WorkspaceDirectory" => json!({"workspaces":[{"id":"w","path":"sample"}]}),
        "VaultChanged" => json!({"type":"rule","scope":{"kind":"global"},"revision":4}),
        "UserSettings" => {
            json!({"locale":"en-US","schemaVersion":3,"projectAgent":{"shell":"bots"},"appearance":{"mode":"light"}})
        }
        "SettingsChanged" => {
            json!({"partial":{"appearance":{"mode":"light"}},"settings":{"locale":"en-US","schemaVersion":3,"projectAgent":{"shell":"bots"},"appearance":{"mode":"light"}},"mirror":{"appearance":{"mode":"light"},"locale":"en-US","shortcuts":{}}})
        }
        "GlobalBotPreferences" => json!({"visible":true,"pinned":false,"revision":"digest"}),
        "McpCompletion" => {
            json!({"sessionId":"s","serverId":"m","ok":true,"oauth":"connected","toolsCount":2,"state":"connected"})
        }
        "OAuthEvent" => {
            json!({"sessionId":"s","authorizationUrl":"https://example.invalid","authMethod":"oauth","flow":"pkce","provider":{"id":"p","oauthStatus":{"status":"connected","accountId":"account"}}})
        }
        "GitStatus" => json!({"kind":"not-git","isGitRepo":false,"observedAt":"time"}),
        "RoutineNotice" => json!({"routineId":"r","revision":2}),
        "crate::runtime_manifest::InstallProgress" => {
            json!({"manifestId":"codex","operationId":"o","phase":"downloading","percent":40})
        }
        "GoalChanged" => {
            json!({"type":"goalRunner:streamStarted","planId":"p","startedAt":5,"turnNumber":2})
        }
        "GroupChanged" => json!({"groupChatId":"g","latestSeq":4,"revision":2}),
        "TextDelta" => {
            json!({"streamId":"s","content":"part","conversationId":"c","streamRevision":4,"resetPreview":true})
        }
        "StreamError" => {
            json!({"streamId":"s","error":"limit","streamFailure":{"code":"429","retryAfterMs":10}})
        }
        "ToolCall" => {
            json!({"streamId":"s","toolCallId":"t","displayName":"test","tool":"test","startedAtMs":1,"args":{"sample":true}})
        }
        "ToolResult" => {
            json!({"streamId":"s","toolCallId":"t","endedAtMs":4,"result":"done","evidenceRefs":["e"]})
        }
        "StreamDone" => {
            json!({"streamId":"s","reason":"stop","usage":{"inputTokens":3,"outputTokens":1}})
        }
        "PolicyResult" => json!({"ok":true,"revision":1,"policy":{"enabled":true}}),
        "MemoryList" => {
            json!({"ok":true,"items":[],"memoryEnabled":true,"policy":{"workspaceId":"global","settingsRevision":"missing","profileRevision":"missing","policyEpoch":3,"globalEnabled":true,"projectEnabled":true,"rawAutoCurate":true,"rawLearnPreferences":true,"useMemory":true,"collectEpisodes":true,"autoCurate":true,"learnPreferences":true,"reasonCodes":[],"rootStatus":{"status":"legacy","readOnly":false}}})
        }
        "VaultOverview" => {
            json!({"ok":true,"globalRules":{"revision":"missing"},"templates":[],"memoryIndexes":[],"approvalRules":{"active":0,"revoked":0}})
        }
        "ActivityEnvelope" => {
            json!({"workspaceId":"w","status":"working","activity":{"workspaceId":"w","turnId":"t","conversationId":"c","revision":2,"startedAt":"t","phase":"running","replyText":"reply","replyTo":[],"segments":[{"toolName":"read","status":"done","input":{"text":"reviewed.txt","redacted":false,"truncated":false}}],"modelSpans":[{"startedAtMs":2,"durationMs":3}]}})
        }

        "ClassicLlmProvidersAddParams" => {
            json!({"name":"x","baseUrl":"url","provider":"p","channelId":"c","authMethod":"key"})
        }
        "ClassicLlmProvidersUpdateParams" => {
            json!({"id":"id","patch":{"name":"x","baseUrl":"url"}})
        }
        "ClassicLlmProvidersAddModelParams" => json!({"groupId":"g","patch":{"model":"m"}}),
        "ClassicUsageSaveChannelBudgetParams" => {
            json!({"groupId":"g","revision":"r","config":{"enabled":true,"monthlyLimitUsd":"1.00"}})
        }
        "ComputerUsePolicyUpdateParams" => {
            json!({"version":1,"expectedRevision":1,"policy":{"enabled":true,"allowed_apps":[],"bot_apps":{}}})
        }
        "RemoteAccessSetConfigParams" => {
            json!({"enabled":false,"expectedRevision":1,"lanDiscoveryEnabled":false,"relayUrl":null})
        }
        "RoutineCreateParams" => {
            json!({"operationId":"op","definition":{"name":"name","prompt":"p","targetKind":"bot","targetId":"id","trigger":{"kind":"cron","expression":"* * * * *","timezone":"UTC"},"enabled":true,"outputMode":"chat_only","misfirePolicy":"skip_to_next"}})
        }
        "ModelRoutingUpdateParams" => {
            json!({"tiers":{"strong":{"primary":"m","primaryTarget":{"kind":"peer","providerId":"p"},"fallbacks":[]}}})
        }
        "ProjectProfileUpdateParams" => {
            json!({"workspaceId":"w","displayName":"name","avatarParts":{"shape":"s","color":"c","backdrop":false}})
        }
        "ProjectMatterEventsParams" => {
            json!({"workspaceId":"w","matterId":"m","version":1,"afterSeq":-1,"limit":40})
        }
        "VaultGlobalRulesSetParams" => json!({"content":"rules","expectedRevision":"rev"}),
        "InteractiveResultsReadStateParams" => {
            json!({"reference":{"owner":{"workspaceId":"w","conversationId":"c"},"contentVersion":"ver","resultId":"id"}})
        }
        "FileRequestPreviewParams" => {
            json!({"senderId":"s","conversationId":"c","reference":{"workspaceId":"w","path":"a","kind":"file"}})
        }
        "FileReadParams" => {
            json!({"senderId":"s","documentReference":{"workspaceId":"w","path":"a","kind":"file"},"previewToken":null})
        }
        "DirectoryRead" => json!({"version":"v1"}),
        "DirectoryView" => {
            json!({"version":"v1","access":"conditional","scope":"s","nextOperation":1,"create":"t","actions":["create","removeRow"],"groups":[]})
        }
        "DirectoryMutation" => {
            json!({"version":"v1","scope":"s","operation":1,"target":"t","change":{"action":"removeRow"}})
        }
        "DirectoryResult" => {
            json!({"version":"v1","scope":"s","operation":1,"target":"t","action":"removeRow","outcome":{"status":"rejected","reason":"stale"}})
        }
        "ProviderDirectory" => {
            json!({"providers":[],"conditions":{"p":{"complete":"a","rename":"b","address":"c"}},"routingRevision":"r"})
        }
        "ProviderSelection" => json!({"id":"p","groupId":"g","expected":"s"}),
        "ProviderChanges" => json!({"selection":example("ProviderSelection"),"name":"edited"}),
        "RoutingChanges" => json!({"expected":"s","patch":{}}),
        "PreferenceView" => json!({"settings":{},"revisions":{"appearance.mode":"r"}}),
        "ApplyPreferencesParams" => {
            json!({"operation":"o","changes":[{"field":"appearance.mode","expected":"r","change":{"action":"set","value":"dark"}}]})
        }
        "PreferenceReceipt" => {
            json!({"operation":"o","fields":["appearance.mode"],"confirmed":example("PreferenceView")})
        }
        "SettingsUpdateParams" => {
            json!({"appearance":{"bodyFontSize":13,"mode":"light","glassOpacity":98},"locale":"zh-CN"})
        }
        "ResourceEditOpenParams" => {
            json!({"senderId":"s","senderRole":"main","request":{"requestId":"q","source":{"kind":"document","reference":{"workspaceId":"w","path":"a","expectedObservation":{"resourceId":"r","contentVersion":"v"}},"observed":{"resourceId":"r","contentVersion":"v"}}}})
        }
        "ResourceEditListParams" => {
            json!({"senderId":"s","senderRole":"main","request":{"workspaceId":"w"}})
        }
        "ResourceEditAcquireParams" => {
            json!({"senderId":"s","senderRole":"main","request":{"handle":{"viewId":"v","windowId":"w","generation":1,"draftId":"d"}}})
        }
        "ResourceEditCloseParams" => {
            json!({"senderId":"s","senderRole":"main","request":{"handle":{"viewId":"v","windowId":"w","generation":1,"draftId":"d"}}})
        }
        "ResourceEditSaveParams" => {
            json!({"senderId":"s","senderRole":"main","request":{"handle":{"viewId":"v","windowId":"w","generation":1,"draftId":"d"},"revision":2,"writer":{"viewId":"v","windowId":"w","generation":"g","token":"t","lease":1},"text":"a"}})
        }
        "ResourceEditSubmitParams" => {
            json!({"senderId":"s","senderRole":"main","request":{"handle":{"viewId":"v","windowId":"w","generation":1,"draftId":"d"},"revision":2,"writer":{"viewId":"v","windowId":"w","generation":"g","token":"t","lease":1},"requestId":"q"}})
        }
        "ResourceEditDiscardParams" => {
            json!({"senderId":"s","senderRole":"main","request":{"handle":{"viewId":"v","windowId":"w","generation":1,"draftId":"d"},"revision":2,"writer":{"viewId":"v","windowId":"w","generation":"g","token":"t","lease":1}}})
        }
        "ReadProjectionV1Request" => {
            json!({"workspaceId":"w","botId":"b","logicalConversationId":"l","locale":"en","limit":20})
        }
        "ProjectionRead" => json!(projection::ReadProjectionV1Response::default()),
        "ProjectionDeltaNotification" => json!(ProjectionDeltaNotification {
            workspace_id: "w".into(),
            projection: Default::default(),
            positions: Default::default(),
            messages: vec![]
        }),
        "crate::pages::PageUpdated" => json!({"pageId":"p","revision":2,"reason":"updated"}),
        "crate::presence::PresenceChanged" => {
            json!({"entityId":"b","serverGeneration":"s","entityKind":"bot","revision":2,"state":"idle"})
        }
        "ClassicChange" => {
            json!({"conversationId":"l","changeType":"created","revision":"r","writerPid":2,"changedAt":"t"})
        }
        "PermissionRequest" => json!({"streamId":"s","call":{"tool":"read"}}),
        "RuntimeCatalog" => {
            json!({"schemaVersion":1,"kinds":["peer"],"instances":[{"kind":"peer","instanceId":"local:peer","default":true}]})
        }
        "SetConversationRuntimeRequest" => {
            json!({"workspaceId":"w","runtimeBinding":{"kind":"peer"}})
        }
        "InputPredictionRequest" => {
            json!({"workspaceId":"w","conversationId":"c","requestId":"r","composerInstanceId":"a","surface":"desktop","mode":"continuation","draftVersion":1,"draftText":"t","selectionStart":1,"selectionEnd":1})
        }
        "Versioned<MatterQuery>" => {
            json!({"workspaceId":"w","matterId":"m","version":1,"page":{"activityLimit":5,"runLimit":3}})
        }
        "Versioned<MatterReadArtifactRequest>" => {
            json!({"workspaceId":"w","matterId":"m","version":1,"relativePath":"spec.md","offset":0,"maxBytes":80})
        }
        "Versioned<MatterCloseRequest>" => {
            json!({"workspaceId":"w","matterId":"m","version":1,"revision":3,"operationId":"o"})
        }
        "Versioned<ForceClose>" => {
            json!({"workspaceId":"w","matterId":"m","version":1,"revision":3,"operationId":"o","force":true,"forceReason":"r","reconcileUnknown":false})
        }
        "Versioned<MatterRequestRevisionRequest>" => {
            json!({"workspaceId":"w","matterId":"m","version":1,"expectedRevision":3,"operationId":"o","body":"b","mustFix":["a"]})
        }
        "Versioned<MatterHandoffRuntimeRequest>" => {
            json!({"workspaceId":"w","matterId":"m","version":1,"operationId":"o","targetRuntime":{"kind":"peer"},"instruction":"x"})
        }
        "ProjectMatterAnswerDecisionParams" => {
            json!({"answers":[{"questionId":"q","text":"answer"}]})
        }
        "DailyUsage" => {
            json!({"days":[{"date":"2026-12-21","totalTokens":43.0}],"totals":{"dayCount":30,"activeDayCount":1,"maxTokens":43.0,"pricedRequestCount":2}})
        }
        "UsageSnapshot" => {
            json!({"schemaVersion":1,"l2":[{"source":"local","observation":{"source":"ledger","page":{"totals":{"observations":1}}}}]})
        }
        "AccessLevel" => {
            json!({"ok":true,"policy":{"workspaceId":"w","conversationId":"c","revision":1,"accessLevel":"ask_before_local","updatedAt":"now","source":"new_bot"},"inherited":false,"botName":"Peer"})
        }
        "MatterView" => {
            json!({"ok":true,"version":1,"matter":{"matterId":"m","doneMeans":[{"id":"matter","text":"read back","status":"open"}],"origin":{"kind":"explicit_user","ref":"c"},"deliveryHistory":[],"specArtifact":{"kind":"spec","runId":"r","relativePath":"spec.md","bytes":7,"sha256":"digest"}},"runs":[{"runId":"r","executionContract":{"schemaVersion":2,"taskKind":"research","execution_mode":"read_only_research","read_only":true,"kind":"research","isolation":"none","capability_ceiling":[],"grant_origin":"dispatch:test"}}]})
        }
        "MatterList" => {
            json!({"ok":true,"version":1,"workspaceId":"w","activeCount":0,"cancelledCount":0,"needsYou":[],"active":[],"delivered":[],"cancelled":[]})
        }
        "BotMutationResponse" => {
            json!({"ok":true,"workspaceId":"w","created":true,"profile":{"workspaceId":"w","kind":"global","displayName":"Peer","agentConversationId":"c"}})
        }
        "UsageStats" => json!({"totals":{}}),
        "StreamUsage" => json!({"streamId":"s","usage":{}}),
        "Vec<WorkspaceRecord>" => json!([]),
        "ActiveStreams" => {
            json!({"conversationIds":["c"],"streams":[{"streamId":"s","conversationId":"c","startedAt":7}]})
        }
        "AuditEvent" => json!({"seq":3,"at":34,"kind":"created","subject":"w","bot":"b"}),
        "BotChanged" => json!({"workspaceIds":["w"],"memoryPolicyChanged":true}),
        "Compaction" => {
            json!({"streamId":"s","conversationId":"c","stage":"done","beforeTokens":4,"afterTokens":2})
        }
        "ConversationChanged" => json!({"workspaceId":"w","conversationId":"c"}),
        "DirectoryChanged" => json!({"dirPath":"sample","senderId":1,"workspaceId":"w"}),
        "EditChanged" => {
            json!({"workspaceId":"w","senderIds":["s",2],"kind":"saved","draftId":"d","revision":1})
        }
        "Grants" => json!({"workspaceId":"w","grantId":"g","decision":"revoke"}),
        "HostNotification" => {
            json!({"title":"Attention","body":"Review","id":"n","routePayload":{"kind":"chat","source":"bot","workspaceId":"w","conversationId":"c"}})
        }
        "MatterChanged" => json!({"workspaceId":"w","matterId":"m","revision":2}),
        "PermissionSettled" => {
            json!({"streamId":"s","toolCallIds":["t"],"granted":false,"reason":"cancelled"})
        }
        "ProvidersChanged" => json!({"reason":"updated","providerId":"p","updated":1}),
        "Refreshed" => json!({"providerId":"p","refreshed":1}),
        "Revision" => json!({"revision":4}),
        "RuntimeEventPayload" => {
            json!({"type":"contextAccounting","sessionId":"s","snapshot":{"model":"test","inputTokens":45}})
        }
        "StreamIdentity" => {
            json!({"streamId":"s","conversationId":"c","streamRevision":5,"error":"cancelled"})
        }
        "TaskChanged" => {
            json!({"reason":"updated","changedAt":"now","workspaceId":"w","taskId":"t"})
        }
        "WorkspacesChanged" => {
            json!({"workspaces":[{"id":"w","path":"sample"}],"activeWorkspace":"w"})
        }
        "ApprovalDecision" => json!({"ok":true,"decision":"allow","resumed":true}),
        "ArtifactRead" => {
            json!({"ok":true,"version":1,"matterId":"m","sha256":"hash","text":"spec","totalBytes":4,"offset":0})
        }
        "BotListResponse" => json!({"ok":true,"items":[]}),
        "BotRead" => json!({"ok":true,"changed":true,"messageId":"m"}),
        "BotRetried" => json!({"ok":true,"turnId":"t","inputId":"i"}),
        "BotSessionCancelled" => {
            json!({"ok":true,"session":{"sessionId":"s","status":"cancelled"}})
        }
        "BotStopped" => json!({"ok":true,"turnId":"t","cancelled":true}),
        "BranchList" => json!({"ok":true,"localBranches":[{"name":"main"}]}),
        "ConversationCreated" => {
            json!({"ok":true,"workspaceId":"w","conversationId":"c","logicalConversationId":"l"})
        }
        "ConversationPage" => {
            json!({"ok":true,"messages":[{"id":"m","content":"sample","role":"assistant"}]})
        }
        "CorePingResult" => json!({"ok":true,"hostProbe":{"ok":true,"surface":"desktop"}}),
        "DefaultBase" => json!({"ok":true,"baseRef":"main"}),
        "Directory" => json!({"ok":true,"entries":[{"name":"file","isDir":false}]}),
        "EditAcquired" => {
            json!({"ok":true,"writer":{"viewId":"v","windowId":"w","generation":1,"token":"test","lease":1}})
        }
        "EditClosed" => json!({"ok":true}),
        "EditDiscarded" => json!({"ok":false,"code":"CONFLICT"}),
        "EditList" => json!({"ok":true,"drafts":[{"id":"d","revision":2,"text":"sample"}]}),
        "EditOpen" => {
            json!({"ok":true,"handle":{"viewId":"v","windowId":"w","generation":1,"draftId":"d"}})
        }
        "EditSaved" => {
            json!({"ok":true,"saved":{"draftId":"d","revision":1,"updatedAt":"now","textVersion":"v"}})
        }
        "EditSubmitted" => {
            json!({"ok":true,"live":true,"hasActualResult":false,"permissionElsewhere":true})
        }
        "FileContent" => {
            json!({"ok":true,"content":"text","identity":{"resourceId":"r","contentVersion":"v"}})
        }
        "GitDiffResult" => json!({"ok":true,"status":"ok","diffText":"diff","untracked":["a"]}),
        "GitOverview" => {
            json!({"ok":true,"repos":[{"repoKey":"repo","branch":"main","ahead":1}],"defaultBases":{"repo":"main"}})
        }
        "GlobalRules" => json!({"ok":true,"content":"rules","revision":"digest"}),
        "GlobalRulesSaved" => json!({"ok":true,"revision":"digest"}),
        "GroupCancelled" => json!({"ok":true,"turnId":"t","cancelPending":true}),
        "GroupChatListResponse" => json!({"ok":true,"items":[],"snapshotRevision":"s"}),
        "GroupMutationResponse" => json!({"ok":true,"meta":{"id":"g","title":"chat"}}),
        "GroupSent" => json!({"ok":true,"inputId":"i","seq":1}),
        "GroupWindow" => json!({"ok":true,"events":[],"snapshotSeq":4,"latestSeq":4}),
        "HandoffAction" => json!({"ok":true,"handled":true,"promoted":true}),
        "InstallOutcome" => json!({"ok":true,"manifestId":"test","installedVersion":"1"}),
        "Instances" => {
            json!({"revision":1,"instances":[{"instanceId":"i","manifestId":"m","enabled":true}]})
        }
        "InteractiveRead" => {
            json!({"ok":true,"state":{"revision":2,"fields":{"name":"test","active":true}}})
        }
        "ManifestCatalog" => {
            json!({"manifests":[{"id":"m","displayName":"Test","transport":"acp_stdio"}]})
        }
        "MarkdownExport" => json!({"ok":true,"markdown":"sample"}),
        "MatterChanges" => {
            json!({"ok":true,"matterId":"m","events":[{"eventId":"e","payload":{"runId":"r","sessionId":"s"},"kind":"run_started","seq":3}]})
        }
        "MatterMutation" => {
            json!({"ok":true,"matterId":"m","eventId":"e","revision":2,"deduped":false})
        }
        "MatterPreview" => json!({"ok":true,"closingBlockers":[],"revision":3}),
        "McpFinish" => json!({"ok":true,"success":true}),
        "MemoryResolution" => json!({"ok":true,"mutationId":"u","revision":"digest"}),
        "MemorySwitches" => json!({"ok":true,"policy":{"workspaceId":"w","globalEnabled":true}}),
        "OAuthCancelResult" => json!({"success":true}),
        "ObligationDecision" => json!({"ok":true,"grantId":"g","decision":"allow"}),
        "PageContent" => json!({"ok":true,"content":"sample"}),
        "PageHistory" => json!({"ok":true,"items":[],"snapshotRevision":"digest"}),
        "PageIndex" => json!({"ok":true,"pages":[{"id":"p","title":"sample"}]}),
        "Prediction" => json!({"status":"ready","candidate":{"kind":"suffix","text":"sample"}}),
        "PredictionCancelled" => json!({"ok":true,"cancelled":true,"requestId":"r"}),
        "PreviewResult" => json!({"ok":true,"status":"ready","token":"t"}),
        "ProfileUpdated" => json!({"ok":true,"profile":{"displayName":"Peer","kind":"global"}}),
        "ProposalAction" => {
            json!({"ok":true,"receipt":{"schemaVersion":1,"proposalId":"p","fingerprint":"digest","automationId":"r","automationName":"run","definitionVersion":2,"lifecycleStatus":"active"}})
        }
        "ReadAvatarResponse" => json!({"ok":true,"dataUrl":"data:test"}),
        "ReadInlineCanvasResponse" => json!({"ok":true,"html":"<p>sample</p>"}),
        "RoutineLaunch" => json!({"ok":true,"runId":"r","status":"started"}),
        "RoutineMutation" => json!({"ok":true,"replayed":true}),
        "RuleRevocation" => json!({"ok":true,"revision":2}),
        "RuntimeSelected" => json!({"ok":true,"runtimeBinding":{"kind":"peer","instanceId":"i"}}),
        "SkillInstallation" => json!({"ok":true,"installedSkillId":"s","scope":"global"}),
        "SubmitInputResponse" => json!({"ok":true,"inputId":"i","turnId":"t"}),
        "VaultRules" => json!({"ok":true,"items":[],"snapshotRevision":"v"}),
        "WorktreeResolution" => {
            json!({"ok":true,"matterId":"m","action":"keep","cleanupWorktree":false})
        }
        "ClassicConversationsListParams" => json!({"includeMessageCount":true}),
        "Empty" => json!({}),
        "ClassicLlmModelsListParams" => json!({"force":true,"id":"sample"}),
        "ClassicLlmOauthCancelParams" => json!({"sessionId":"s"}),
        "ClassicLlmOauthStartParams" => json!({"id":"sample"}),
        "ClassicLlmProvidersRemoveParams" => json!({"id":"sample"}),
        "ClassicLlmProvidersRemoveGroupParams" => json!({"groupId":"g"}),
        "ClassicLlmProvidersSetDefaultParams" => json!({"id":"sample"}),
        "ClassicLlmProvidersTestParams" => json!({"id":"sample"}),
        "ClassicMcpConnectAndRegisterParams" => {
            json!({"serverName":"sample","serverUrl":"https://example.invalid"})
        }
        "ClassicMcpOauthCancelParams" => json!({"sessionId":"s"}),
        "ClassicMcpOauthFinishParams" => json!({"authorizationCode":"sample","serverId":"sample"}),
        "ClassicMcpOauthStartParams" => json!({"serverId":"sample"}),
        "ClassicMcpRefreshManifestParams" => json!({"serverId":"sample"}),
        "ClassicMcpSetEnabledParams" => json!({"enabled":true,"serverId":"sample"}),
        "ClassicSkillsListParams" => json!({}),
        "ClassicSkillsDisableParams" => json!({"skillId":"sample"}),
        "ClassicSkillsEnableParams" => json!({"skillId":"sample"}),
        "ClassicSkillsQoderInstallParams" => json!({"slug":"sample","workspaceId":"w"}),
        "ClassicSkillsQoderQueryParams" => json!({"page":1,"query":"sample"}),
        "ClassicSkillsSkillhubInstallParams" => json!({"slug":"sample","workspaceId":"w"}),
        "ClassicSkillsSkillhubQueryParams" => json!({"page":1,"query":"sample"}),
        "ClassicUsageChannelBudgetParams" => json!({"groupId":"g"}),
        "ClassicUsageStatsParams" => json!({"forceRefresh":false}),
        "ClassicUsageDailyParams" => json!({"range":"30d"}),
        "UsageSnapshotQueryParams" => {
            json!({"window":"30d","includeDaily":true,"includeActivity":true})
        }
        "ComputerUseEmergencyStopParams" => json!({"version":1}),
        "ComputerUsePolicyGetParams" => json!({"version":1}),
        "Ping" => json!({"probeHost":true}),
        "FsReadDirParams" => json!({"absPath":"sample","workspaceRoot":"sample"}),
        "GitDiffParams" => {
            json!({"comparison":"working_tree","relPath":"sample","workspaceRoot":"sample"})
        }
        "GitDiffRangeParams" => {
            json!({"fromRef":"sample","toRef":"sample","workspaceRoot":"sample"})
        }
        "ArchiveGroupChatRequest" => {
            json!({"groupChatId":"sample","operationId":"sample","expectedRevision":1})
        }
        "CancelGroupTurnRequest" => {
            json!({"groupChatId":"sample","turnId":"sample","scope":"sample"})
        }
        "CreateGroupChatRequest" => {
            json!({"operationId":"sample","title":"sample","memberBotIds":[]})
        }
        "SendGroupChatRequest" => {
            json!({"groupChatId":"sample","operationId":"sample","inputId":"sample","text":"sample","onBusy":"sample"})
        }
        "UpdateGroupChatRequest" => {
            json!({"groupChatId":"sample","operationId":"sample","expectedRevision":1,"patch":{}})
        }
        "GroupWindowRequest" => json!({"groupChatId":"sample","limit":1}),
        "InputPredictionCancelParams" => json!({"composerInstanceId":"sample"}),
        "LocaleSetParams" => json!({"locale":"en-US"}),
        "MemoryCandidatesResolveParams" => {
            json!({"action":"accept","candidateId":"sample","workspaceId":"w"})
        }
        "PageGetParams" => json!({"pageId":"sample","revision":1}),
        "PageListParams" => json!({"ownerBotId":"sample"}),
        "PageRevisionsParams" => json!({"pageId":"sample"}),
        "Workspace" => json!({"workspaceId":"sample"}),
        "ProjectAccessUpdateParams" => json!({"accessLevel":"ask_before_local","workspaceId":"w"}),
        "ProjectBotActHandoffCardParams" => {
            json!({"action":"accept","handoffId":"sample","workspaceId":"w"})
        }
        "ProjectBotCancelSessionParams" => {
            json!({"reason":"sample","sessionId":"s","workspaceId":"w"})
        }
        "CreateBot" => json!({"kind":"sample","displayName":"sample"}),
        "DecideApprovalRequest" => {
            json!({"workspaceId":"sample","approvalId":"sample","decision":"sample"})
        }
        "DecideObligationRequest" => {
            json!({"workspaceId":"sample","grantId":"sample","decision":"sample"})
        }
        "ProjectBotGlobalPreferencesUpdateParams" => {
            json!({"pinned":true,"visible":true,"expectedRevision":"revision"})
        }
        "ProjectBotMarkReadParams" => json!({"workspaceId":"w"}),
        "ProjectBotNewConversationParams" => json!({"workspaceId":"w"}),
        "ReadConversationRequest" => json!({"workspaceId":"sample"}),
        "ProjectBotRetryParams" => json!({"turnId":"sample","workspaceId":"w"}),
        "ProjectBotSearchParams" => json!({"query":"sample","workspaceId":"w"}),
        "ProjectBotStopResponseParams" => json!({"turnId":"sample","workspaceId":"w"}),
        "SubmitInputRequest" => {
            json!({"workspaceId":"sample","inputId":"sample","surface":"sample","text":"sample"})
        }
        "ProjectGitBranchesParams" => json!({"repoKey":"sample","workspaceId":"w"}),
        "ProjectGitOverviewParams" => json!({"workspaceId":"w"}),
        "ProjectGitSetDefaultBaseParams" => {
            json!({"baseRef":"main","repoKey":"sample","workspaceId":"w"})
        }
        "ProjectGitStatusParams" => json!({"workspaceId":"w"}),
        "ReadInlineCanvasRequest" => json!({"workspaceId":"sample","file":"sample"}),
        "ProjectMatterClosePreviewParams" => json!({"matterId":"m","version":1,"workspaceId":"w"}),
        "ProjectMatterExportMarkdownParams" => {
            json!({"matterId":"m","version":1,"workspaceId":"w"})
        }
        "ProjectBotListParams" => json!({"initialRoster":true}),
        "ProjectMatterListParams" => json!({"version":1,"workspaceId":"w"}),
        "ProjectMatterReopenParams" => {
            json!({"briefRevision":1,"matterId":"m","operationId":"sample","reason":"sample","revision":1,"version":1,"workspaceId":"w"})
        }
        "ProjectMatterRetryFinalizationParams" => {
            json!({"matterId":"m","operationId":"sample","version":1,"workspaceId":"w"})
        }
        "ProjectMemoryListParams" => json!({"workspaceId":"w"}),
        "ProjectMemorySetSwitchesParams" => {
            json!({"globalEnabled":true,"projectEnabled":true,"workspaceId":"w"})
        }
        "ProjectWorktreeHandoffResolveParams" => {
            json!({"action":"sample","matterId":"sample","operationId":"sample","workspaceId":"sample"})
        }
        "RemoteAccessRevokeDeviceParams" => json!({"deviceId":"sample"}),
        "RoutineDeleteParams" => {
            json!({"expectedRevision":1,"operationId":"sample","routineId":"sample"})
        }
        "RoutineProposalActParams" => {
            json!({"action":"sample","conversationId":"sample","proposalId":"sample","fingerprint":"sample"})
        }
        "RoutineRunNowParams" => {
            json!({"expectedRevision":1,"operationId":"sample","routineId":"sample"})
        }
        "RoutineSetRuntimePausedParams" => json!({"paused":true}),
        "RoutineToggleParams" => {
            json!({"enabled":true,"expectedRevision":1,"operationId":"sample","routineId":"sample"})
        }
        "RuntimeInstallParams" => json!({"manifestId":"m"}),
        "RuntimeInstancesProbeParams" => json!({"all":true}),
        "RuntimeInstancesSetDefaultParams" => json!({"expectedRevision":1,"instanceId":"i"}),
        "RuntimePoolReleaseParams" => json!({"all":true}),
        "RuntimeProbeParams" => json!({"kind":"peer"}),
        "VaultRulesRevokeParams" => {
            json!({"expectedRevision":1,"operationId":"sample","ruleId":"sample"})
        }
        "IngestAttachmentParams" => json!({"workspaceId":"w","path":"sample.txt"}),
        "IngestAttachmentResult" => json!({"ok":true}),
        "ClassicChatReattachParams" => json!({"conversationId":"c"}),
        "Option<ClassicChatReattachResult>" => {
            json!({"conversationId":"c","streamId":"worker-1","isStreaming":true})
        }
        "ClassicConversationGetParams" => json!({"id":"c","limit":48}),
        "Option<ClassicConversationWindow>" => {
            json!({"meta":{"id":"c"},"window":[],"hasMore":false})
        }
        "UninstallMcpParams" => json!({"serverId":"m"}),
        "UninstallMcpResult" => json!({"ok":true}),
        "UninstallSkillParams" => json!({"skillId":"s"}),
        "UninstallSkillResult" => json!({"ok":true}),
        "UploadSkillZipParams" => json!({"zipBase64":"UEs=","scope":"global"}),
        "GroupBoundary" => json!({"groupChatId":"g","operationId":"op"}),
        "MemoryCandidatesResult" => json!({"ok":true,"items":[]}),
        "BotDetailResult" => json!({"ok":true,"path":"/tmp"}),
        "GetSessionParams" => json!({"sessionId":"s"}),
        "BotSessionDetailResult" => json!({"ok":true}),
        "BotHostConfigureParams" => json!({"enabled":true}),
        "BotHostStatusResult" => json!({"enabled":true,"ok":true}),
        "ReadInputImageParams" => {
            json!({"workspaceId":"w","blobDigest":"abc","mimeType":"image/png"})
        }
        "ReadInputImageResult" => json!({"ok":true}),
        "RebindFolderParams" => json!({"workspaceId":"w","workspacePath":"/tmp"}),
        "RebindFolderResult" => json!({"ok":true}),
        "RequestClaimClosureParams" => json!({"workspaceId":"w","sessionId":"s"}),
        "ClaimClosureResult" => json!({"ok":true}),
        "FencedCheckoutsResult" => json!({"ok":true,"candidates":[]}),
        "OwnerRemoveCheckoutParams" => {
            json!({"workspaceId":"w","worktreeId":"wt","ownerConfirmedNoLiveProcess":true,"allowDirty":false,"removeDirectory":true})
        }
        "OwnerCheckoutResult" => json!({"ok":true}),
        "RoutineRunsParams" => json!({"routineId":"r","limit":10}),
        "RoutineRunsResult" => json!({"ok":true,"items":[]}),
        "crate::runtime_manifest::RuntimeInstanceMutationInput" => {
            json!({"expectedRevision":1,"instanceId":"i"})
        }
        "crate::runtime_manifest::RuntimeInstanceUpsertInput" => {
            json!({"expectedRevision":1,"instance":{"instanceId":"i","manifestId":"codex","displayName":"Codex","enabled":true,"authMode":"byos","idleReleaseMinutes":5}})
        }
        "VaultRulesListParams" => json!({}),
        "LoginPlanParams" => json!({"instanceId":"i","expectedRevision":1}),
        "LoginPlanResult" => {
            json!({"instanceId":"i","manifestId":"codex","revision":1,"program":"/usr/bin/codex","args":["auth"],"env":{}})
        }
        "OpenLoginTerminalResult" => json!({"opened":true,"revision":2,"requiresReprobe":true}),
        "MemoryForgetParams" => json!({"workspaceId":"w","id":"m"}),
        "ConfirmPairingParams" => {
            json!({"pairingId":"p","confirmationId":"c","fingerprint":"123456","approve":true})
        }
        "ConfirmPairingResult" => json!({"ok":true,"confirmationId":"c"}),
        "PendingConfirmationsResult" => json!({"pendingConfirmations":[]}),
        "GroupGetParams" => json!({"groupChatId":"g"}),
        "GroupGetResult" => json!({"ok":true,"latestSeq":1}),
        "RosterViewResult" => {
            json!({"ok":true,"workspaceId":"w","registrationId":"r","allowChatRosterEdit":true,"revision":1,"items":[]})
        }
        "RosterPatchParams" => {
            json!({"workspaceId":"w","registrationId":"r","operationId":"o","expectedRevision":1,"edit":{"action":"remove","id":"a"}})
        }
        "RosterPatchResult" => {
            json!({"ok":true,"workspaceId":"w","registrationId":"r","operationId":"o","rosterRevision":2,"action":"setEditAllowed","allowChatRosterEdit":false,"changed":true,"replayed":false})
        }
        "ListApprovalsParams" => json!({"workspaceId":"w"}),
        "ListApprovalsResult" => json!({"ok":true,"approvals":[]}),
        "ListObligationGrantsParams" => json!({"workspaceId":"w"}),
        "ListObligationGrantsResult" => json!({"ok":true,"grants":[]}),
        "BotHostStatusParams" => json!({"workspaceId":"w"}),
        "BotHostStatusFullResult" => json!({"enabled":true,"ok":true}),
        "ProjectionActionParams" => {
            json!({"workspaceId":"w","botId":"b","logicalConversationId":"l","operationId":"op","actionId":"act","expectedVersion":1})
        }
        "ProjectionActionResult" => json!({"status":"committed"}),
        "VerifySessionParams" => {
            json!({"workspaceId":"w","sessionId":"s","operationId":"op","expectedVersion":1,"expectedResultId":"r"})
        }
        "VerifySessionResult" => json!({"ok":true}),
        "MatterCommentParams" => {
            json!({"workspaceId":"w","matterId":"m","operationId":"op","version":1,"body":"note"})
        }
        "CoordinationLogParams" => json!({"workspaceId":"w"}),
        "CoordinationLogResult" => json!({"ok":true,"items":[]}),
        "SubmitCoordinationDecisionParams" => {
            json!({"workspaceId":"w","requestId":"r","expectedRevision":1,"actionKind":"answer","actorRef":"user:desktop","inputId":"in"})
        }
        "SubmitCoordinationDecisionResult" => json!({"ok":true}),
        "DocumentRefLookupParams" => {
            json!({"reference":{"workspaceId":"w","kind":"file","path":"a"}})
        }
        "ResolveDocumentResult" => json!({"ok":true,"target":"/tmp/a","root":"/tmp"}),
        "ReadImageDataUrlResult" => json!({"ok":true,"dataUrl":"data:image/png;base64,AA=="}),
        "LocalOllamaProbe" => {
            json!({"reachable":true,"endpoint":"http://127.0.0.1:11434/v1","models":[{"id":"qwen3-coder:30b","label":"qwen3-coder:30b (30B)","sizeBytes":18500000000u64,"parameterSize":"30B"}]})
        }
        "WorkspaceDiscoverParams" => json!({"limit":12}),
        "WorkspaceDiscoveryResult" => {
            json!({"ok":true,"items":[{"path":"/Users/demo/Projects/app","displayPath":"~/Projects/app","name":"app","isGitRepo":true,"sources":["codex","git_root"],"lastActiveMs":1798165183000u64}],"truncated":false,"skippedBoundCount":1})
        }
        "WorkerSendRequest" => json!({
            "workspaceId": "ws-1",
            "targetKind": "matter_run",
            "targetId": "run-1",
            "matterId": "m-1",
            "operationId": "op-send-1",
            "text": "请补充单测",
            "intent": "followup"
        }),
        "WorkerSendResponse" => json!({
            "ok": true,
            "deliveryId": "op-send-1",
            "targetKind": "matter_run",
            "targetId": "run-1",
            "outcome": "queued_for_next_turn",
            "targetEpoch": 0,
            "queueSeq": 1,
            "deduped": false,
            "queuedCount": 1
        }),
        "QueueListRequest" => json!({
            "workspaceId": "ws-1",
            "targetKind": "main_chat",
            "targetId": "conv-1"
        }),
        "QueueListResponse" => json!({
            "ok": true,
            "workspaceId": "ws-1",
            "targetKind": "main_chat",
            "targetId": "conv-1",
            "engineKind": "codex",
            "supportsMidTurnSteer": true,
            "canSteerLive": true,
            "headState": "running",
            "currentEpoch": 0,
            "items": [{
                "queueId": "q-1",
                "targetKind": "main_chat",
                "targetId": "conv-1",
                "seq": 1,
                "priorityRank": 0,
                "previewText": "这个布局有点问题",
                "fullText": "这个布局有点问题",
                "attachmentCount": 1,
                "attachments": [{
                    "id": "att-1",
                    "name": "shot.png",
                    "kind": "image",
                    "mimeType": "image/png"
                }],
                "createdAtMs": 1798165183000i64,
                "canSteerLive": true,
                "supportsMidTurnSteer": true,
                "engineKind": "codex",
                "status": "queued",
                "version": 1
            }]
        }),
        "SetWorkerEffortRequest" => json!({
            "workspaceId":"w","sessionId":"s","followUpEpoch":2,
            "expectedKey":"key","expectedRevision":3,"effort":"high"
        }),
        "WorkerEffortView" => json!({
            "key":"key","revision":4,"instanceId":"local:peer","modelId":"model",
            "currentEffort":"medium","nextEffort":"high"
        }),
        "QueueActionRequest" => json!({
            "workspaceId": "ws-1",
            "targetKind": "main_chat",
            "targetId": "conv-1",
            "action": "withdraw_to_edit",
            "queueId": "q-1",
            "expectedVersion": 1
        }),
        "QueueActionResponse" => json!({
            "ok": true,
            "status": "applied",
            "restoredText": "这个布局有点问题",
            "remainingCount": 0,
            "items": []
        }),
        "ReceiptQuery" => json!({"workspaceId":"w","registrationId":"bot","targetKind":"main_chat",
            "targetId":"L","method":"project.bot.submitInput","operationId":"key"}),
        "AdmissionReceipt" => json!({"original":example("ReceiptQuery"),"evidence":{"stage":"unconfirmed"}}),
        "QueueDeltaNotification" => json!({
            "workspaceId": "ws-1",
            "targetKind": "main_chat",
            "targetId": "conv-1",
            "engineKind": "codex",
            "supportsMidTurnSteer": true,
            "canSteerLive": true,
            "headState": "running",
            "currentEpoch": 0,
            "revision": 2,
            "items": []
        }),
        _ => panic!("Missing fixture for {name}"),
    }
}

pub fn check<T: Serialize + DeserializeOwned>(name: &str) -> Value {
    let fixture = example(name);
    let typed =
        serde_json::from_value::<T>(fixture.clone()).unwrap_or_else(|err| panic!("{name}: {err}"));
    let bytes = serde_json::to_vec(&typed).unwrap();
    let canonical: Value = serde_json::from_slice(&bytes).unwrap();
    fn retained(path: &str, input: &Value, output: &Value) {
        match (input, output) {
            (Value::Object(before), Value::Object(after)) => {
                for (k, v) in before {
                    // A nullable optional field can canonicalize null to absence.
                    if v.is_null() && !after.contains_key(k) {
                        continue;
                    }
                    retained(&format!("{path}.{k}"), v, &after[k]);
                }
            }
            (Value::Array(before), Value::Array(after)) => {
                assert_eq!(before.len(), after.len(), "{path}");
                for (i, (v, w)) in before.iter().zip(after).enumerate() {
                    retained(&format!("{path}[{i}]"), v, w);
                }
            }
            _ => assert_eq!(input, output, "{path}"),
        }
    }
    retained(name, &fixture, &canonical);
    if let Value::Object(obj) = &canonical {
        assert!(obj.keys().all(|k| !k.contains('_')), "{name}");
    }
    assert_eq!(
        canonical,
        json!(serde_json::from_value::<T>(canonical.clone()).unwrap()),
        "{name}"
    );
    canonical
}

pub fn event<N: NotificationSpec>(name: &str) {
    let canonical = check::<N::Payload>(name);
    let encoded = serde_json::to_vec(&canonical).unwrap();
    let input = serde_json::from_slice(&encoded).unwrap();
    let decoded = decode_notification::<N>(N::METHOD, input).unwrap();
    assert_eq!(canonical, json!(decoded), "{}", N::METHOD);
    assert!(decode_notification::<N>("invalid", canonical).is_err());
}

#[test]
fn legacy_user_settings_with_custom_colors_palette_round_trips() {
    let payload = json!({
        "ok": true,
        "schemaVersion": 3,
        "locale": "zh-CN",
        "appearance": {
            "windowMaterial": "glass",
            "mode": "system",
            "palette": "frost",
            "density": "comfortable",
            "fontScale": "medium",
            "customColors": {
                "light": {
                    "accent": "#2563EB",
                    "background": "#FFFFFF",
                    "foreground": "#1A1B1E"
                },
                "dark": {
                    "accent": "#60A5FA",
                    "background": "#151518",
                    "foreground": null
                }
            },
            "codeFontSize": 12,
            "diffMarkerMode": "color",
            "glassOpacity": 100,
            "bodyFontSize": 14,
            "diffStyle": "split",
            "chatAmbientStyle": "bot",
            "chatAmbientFlow": true
        },
        "updateChannel": "stable",
        "localAccessLevel": "full_local",
        "projectAgent": {
            "shell": "bots",
            "shellIntroPending": false,
            "shellIntroDismissed": true,
            "proactivity": "standard",
            "quietHours": { "enabled": false, "start": "23:00", "end": "08:00" },
            "digestTime": "09:00",
            "interactiveResults": true,
            "concurrency": 4,
            "communicationStyle": "detailed"
        },
        "workspaces": [{
            "id": "ws-1",
            "path": "/tmp/demo",
            "name": "Demo",
            "addedAt": "2026-12-01T00:00:00Z",
            "linkedFolders": []
        }],
        "activeWorkspace": "ws-1",
        "desktopRosterPins": ["ws-1"],
        "desktopColumnWidths": [249, 459]
    });
    let parsed: responses::UserSettings = serde_json::from_value(payload).unwrap();
    assert_eq!(parsed.schema_version, Some(3));
    assert_eq!(
        parsed.desktop_column_widths,
        Some(responses::DesktopColumnWidths([249, 459]))
    );
    let Some(responses::AppearanceSetting::Options(opts)) = parsed.appearance.as_ref() else {
        panic!("expected AppearanceSetting::Options");
    };
    let Some(params::AppearancePreference::Palette(custom)) = opts.get("customColors") else {
        panic!("expected customColors Palette");
    };
    assert_eq!(custom["light"]["accent"].as_deref(), Some("#2563EB"));
    assert_eq!(custom["dark"]["foreground"], None);
    let roundtrip = json!(parsed);
    let reparsed: responses::UserSettings = serde_json::from_value(roundtrip).unwrap();
    assert_eq!(parsed, reparsed);
}

#[test]
fn r45_all_four_engines_worker_segments_and_session_view_round_trip() {
    // Repro #1: external engine string JSON result
    let ext_page = json!({
        "meta": {"id": "c-ext"},
        "window": [{
            "id": "ext-1",
            "role": "assistant",
            "createdAt": 1798102800000_u64,
            "at": 1798102800000.0_f64,
            "segments": [{
                "type": "tool-call",
                "toolCallId": "tc-1",
                "tool": "codex.commandExecution",
                "args": {"command": ["git", "status"], "limit": 10, "dryRun": true},
                "result": "{\"status\":\"success\",\"tool\":\"codex.commandExecution\",\"summary\":\"rg -n sidebar\",\"exitCode\":0}"
            }]
        }],
        "hasMore": false
    });
    let parsed_ext: responses::ClassicConversationWindow =
        serde_json::from_value(ext_page).unwrap();
    assert_eq!(parsed_ext.window.unwrap().len(), 1);

    // Repro #2: reattach with string result and signed i64 startedAt/createdAt
    let reattach = json!({
        "conversationId": "c-ext",
        "streamId": "worker-1",
        "isStreaming": true,
        "startedAt": 1798102800000_i64,
        "createdAt": -1_i64,
        "segments": [{"type": "tool-call", "toolCallId": "tc-2", "result": "{\"status\":\"success\"}"}]
    });
    let parsed_reattach: responses::ClassicChatReattachResult =
        serde_json::from_value(reattach).unwrap();
    assert_eq!(parsed_reattach.started_at, Some(1798102800000));

    // Repro #3, #4, #5, #6: Peer Core map error, dangling string result, seq args, string/list output
    let core_page = json!({
        "meta": {"id": "c-core"},
        "window": [{
            "id": "core-1",
            "role": "assistant",
            "createdAt": 1798102800000_u64,
            "segments": [
                {
                    "type": "tool-call",
                    "toolCallId": "tc-err",
                    "tool": "bash",
                    "args": {"command": ["rg", "-n", "foo"]},
                    "result": {"status": "failed", "failed": true, "error": {"code": "exec_err", "message": "boom", "recoverable": true}, "output": "file contents"}
                },
                {
                    "type": "tool-call",
                    "toolCallId": "tc-dangling",
                    "tool": "read_file",
                    "result": "工具结果未返回（本轮已结束）"
                },
                {
                    "type": "tool-call",
                    "toolCallId": "tc-list-out",
                    "tool": "search_files",
                    "result": {"status": "success", "output": ["a.rs", "b.rs"]}
                }
            ]
        }]
    });
    let parsed_core: responses::ClassicConversationWindow =
        serde_json::from_value(core_page).unwrap();
    assert_eq!(
        parsed_core.window.unwrap()[0]
            .segments
            .as_ref()
            .unwrap()
            .len(),
        3
    );

    // Repro #7: WorkerSessionView retains workingPlan, executionClaimClosure, retainedUnknowns, coordination, verificationProgress
    let sess = json!({
        "sessionId": "sess-1",
        "workspaceId": "ws-1",
        "conversationId": "c-1",
        "followUpEpoch": 1,
        "workerPhase": "verifying",
        "workingPlan": {"epoch": 1, "revision": 2, "summary": "检查", "completed": 1, "total": 2, "steps": [{"title": "s1", "status": "done"}]},
        "executionClaimClosure": {"closureId": "cl-1", "proof": "verified_dead", "unknownCalls": []},
        "retainedUnknowns": [{"closureId": "cl-1", "proof": "verified_dead", "unknownCalls": []}],
        "deliveryBinding": {"worktreePath": "/tmp/wt", "effectiveIsolation": "worktree"},
        "coordination": {"operationId": "op-1", "action": "replace", "phase": "settled"},
        "verificationProgress": {"continuationId": "vc-1", "startedAt": "2026-12-24T08:00:00Z", "lastProgressAt": "2026-12-24T08:01:00Z", "observationCount": 3}
    });
    let parsed_sess: responses::WorkerSessionView = serde_json::from_value(sess).unwrap();
    assert!(parsed_sess.working_plan.is_some());
    assert!(parsed_sess.execution_claim_closure.is_some());
    assert!(parsed_sess.retained_unknowns.is_some());
    assert!(parsed_sess.coordination.is_some());
    assert!(parsed_sess.verification_progress.is_some());
    assert!(matches!(
        parsed_sess.worker_phase,
        Some(responses::WorkerPhaseOrText::Text(ref s)) if s == "verifying"
    ));

    // Regression: running sub-workers emit tagged peer_runtime::model::RequestPhase objects in workerPhase.
    for (phase_json, expected_phase) in [
        (json!({"phase": "waiting_headers"}), "waiting_headers"),
        (
            json!({"phase": "retrying_backoff", "attempt": 2, "delayMs": 1000, "timeout": true}),
            "retrying_backoff",
        ),
        (
            json!({"phase": "streaming", "chars": 512, "elapsedMs": 1200}),
            "streaming",
        ),
        (json!({"phase": "executing_tool"}), "executing_tool"),
        (json!({"phase": "settling"}), "settling"),
    ] {
        let running = json!({
            "ok": true,
            "session": {
                "sessionId": "sess-run",
                "workspaceId": "ws-1",
                "conversationId": "c-1",
                "followUpEpoch": 0,
                "status": "running",
                "workerPhase": phase_json,
            }
        });
        let decoded: responses::BotSessionDetailResult = serde_json::from_value(running).unwrap();
        assert!(decoded.ok);
        let sess = decoded.session.unwrap();
        assert!(matches!(
            sess.worker_phase,
            Some(responses::WorkerPhaseOrText::Object(ref detail)) if detail.phase == expected_phase
        ));
    }

    // Regression: nested tool args, array-of-object outputs, legacy null provider fields & collections.
    let nested_seg_page = json!({
        "meta": {"id": "c-nested"},
        "window": [{
            "id": "n-1",
            "role": "assistant",
            "durationMs": 1234.0,
            "segments": [{
                "type": "tool-call",
                "args": {
                    "edits": [{"target": "old", "replacement": "new"}],
                    "meta": {"dryRun": true, "line": 42}
                },
                "result": {
                    "status": "success",
                    "touchedPaths": ["a.rs", null],
                    "output": [{"path": "a.rs", "bytes": 12}]
                }
            }]
        }]
    });
    let _: responses::ClassicConversationWindow = serde_json::from_value(nested_seg_page).unwrap();

    let dirty_providers: Vec<responses::Provider> = serde_json::from_value(json!([{
        "id": null,
        "name": 42,
        "modelLabel": 99,
        "baseUrl": null,
        "contextWindow": 128000.0,
        "supportsVision": "true",
        "reasoningEffortLevels": ["low", null, 1024],
        "reasoningEffortMap": {"low": 1024, "none": null, "high": {"budget_tokens": 8192}, "fast": true},
        "customHeaders": {"X-A": 1, "X-B": null, "X-List": ["a", 2]},
        "modelOptionValues": {"ctx": {"mode": "auto"}},
        "spendBudget": {"enabled": "true", "policy": 1, "warnThresholds": [0.5, null, "0.9"], "anchor": {"periodKey": "2026-12", "amountUsd": 12.5, "capturedAtUtc": "2026-12-01T00:00:00Z", "source": "manual"}},
        "oauthStatus": {"status": null}
    }])).unwrap();
    assert_eq!(dirty_providers.len(), 1);
    assert_eq!(dirty_providers[0].context_window, Some(128000));
    assert_eq!(dirty_providers[0].supports_vision, Some(true));

    let _: common::BotListResponse =
        serde_json::from_value(json!({"ok": "true", "items": null})).unwrap();
    let _: wire::MatterList =
        serde_json::from_value(json!({"ok": true, "active": [null], "needsYou": null})).unwrap();
    let _: wire::Instances =
        serde_json::from_value(json!({"instances": null, "discoveredInstances": [null]})).unwrap();
    let _: responses::DeviceList = serde_json::from_value(json!({"devices": null})).unwrap();
    let _: responses::BranchList = serde_json::from_value(
        json!({"ok": true, "localBranches": null, "remoteBranches": [null]}),
    )
    .unwrap();
}

#[test]
fn r45_repro_gate_checkout_and_g1_to_g17_settings_matrix() {
    // Repro #10: GateView preserves createdAt, updatedAt, answeredAt, sourceTurnId
    let gate_json = json!({
        "gateId": "g-1",
        "status": "answered",
        "createdAt": "2026-12-24T08:43:00Z",
        "updatedAt": "2026-12-24T08:44:00Z",
        "answeredAt": "2026-12-24T08:44:00Z",
        "sourceTurnId": "turn-12"
    });
    let g: responses::GateView = serde_json::from_value(gate_json).unwrap();
    assert_eq!(g.created_at.as_deref(), Some("2026-12-24T08:43:00Z"));
    assert_eq!(g.updated_at.as_deref(), Some("2026-12-24T08:44:00Z"));
    assert_eq!(g.answered_at.as_deref(), Some("2026-12-24T08:44:00Z"));
    assert_eq!(g.source_turn_id.as_deref(), Some("turn-12"));

    // Repro #11 (G1): SandboxAvailability::Unavailable
    let sandbox_unavail = json!({
        "platform": "macos",
        "scope": "platform_probe",
        "probe": {"availability": {"unavailable": {"reason": "launcher_unavailable"}}}
    });
    let sr: responses::SandboxReport = serde_json::from_value(sandbox_unavail).unwrap();
    assert!(matches!(
        sr.probe.unwrap().availability,
        responses::Availability::Unavailable { .. }
    ));

    // Repro #13: FencedCheckoutCandidate keeps liveProcessDetected & listeningPorts
    let cand = json!({
        "worktreeId": "wt-61",
        "activeRunPresent": false,
        "liveProcessDetected": true,
        "listeningPorts": [3000, 8080]
    });
    let fc: responses::FencedCheckoutCandidate = serde_json::from_value(cand).unwrap();
    assert_eq!(fc.live_process_detected, Some(true));
    assert_eq!(fc.listening_ports, Some(vec![3000, 8080]));

    // G2, G3, G4, G5, G6, G15: Legacy Provider with numeric reasoningEffortMap, monthlyLimitUsd, float timestamp, string price, non-string header, numeric expiresAt
    let prov = json!({
        "id": "prov-legacy",
        "groupId": "grp-1",
        "name": "Claude Legacy",
        "reasoningEffortMap": {"high": 8192, "low": "minimal"},
        "spendBudget": {"enabled": true, "monthlyLimitUsd": 200, "warnThresholds": [0.8]},
        "lastCheckedAt": 1766564000123.0_f64,
        "lastSuccessAt": 1766564000123.0_f64,
        "metadataSyncedAt": 1766564000123.0_f64,
        "inputPrice": "0.15",
        "outputPrice": 1.25,
        "customHeaders": {"X-Timeout": 30, "X-Beta": true, "X-Name": "peer"},
        "oauthStatus": {"status": "connected", "accountId": "acct-1", "expiresAt": 1799000000000_u64}
    });
    let p: responses::Provider = serde_json::from_value(prov).unwrap();
    assert_eq!(p.id, "prov-legacy");
    assert_eq!(
        p.reasoning_effort_map.as_ref().unwrap().get("high"),
        Some(&responses::EffortMapEntry::Number(
            serde_json::Number::from(8192)
        ))
    );

    // G7, G8b, G8c, G9a, G9b, G10, G11, G14, G17: Dirty legacy UserSettings
    let dirty_settings = json!({
        "ok": true,
        "desktopColumnWidths": [249.0, 459.0],
        "appearance": {
            "mode": "light",
            "recentPalettes": ["frost", "paper"],
            "customColors": {
                "light": {
                    "accent": 123,
                    "nested": {"bg": "#ffffff", "fg": null}
                }
            }
        },
        "shortcuts": {
            "open_settings": null,
            "toggle_panel": {"accelerator": "Cmd+,"}
        },
        "memory": {
            "autoCurate": "yes",
            "learnPreferences": "false"
        },
        "projectAgent": {
            "enabled": "true",
            "shell": "bots"
        },
        "workspaces": [{
            "workspaceId": "ws-legacy",
            "path": "/tmp/legacy"
        }]
    });
    let us: responses::UserSettings = serde_json::from_value(dirty_settings).unwrap();
    assert_eq!(us.desktop_column_widths.unwrap().0, [249, 459]);
    assert_eq!(us.workspaces.unwrap()[0].id, "ws-legacy");
    assert_eq!(
        us.memory.unwrap().auto_curate.unwrap().as_bool(),
        Some(true)
    );
    assert_eq!(
        us.project_agent.unwrap().enabled.unwrap().as_bool(),
        Some(true)
    );

    // G12: MemoryList with managedTopics = true
    let mem_list = json!({"ok": true, "items": [], "managedTopics": true});
    let ml: responses::MemoryList = serde_json::from_value(mem_list).unwrap();
    assert!(matches!(
        ml.managed_topics,
        Some(responses::ManagedTopicsOrFlag::Flag(true))
    ));

    // G13: MemoryCandidateRow without candidateId
    let cand_row = json!({"ok": true, "candidates": [{"id": "c-1", "revision": 2, "action": "conflict", "text": "偏好简洁中文"}]});
    let mc: responses::MemoryCandidatesResult = serde_json::from_value(cand_row).unwrap();
    assert_eq!(mc.candidates.unwrap()[0].id.as_deref(), Some("c-1"));

    // G16: VaultRules with legacy unknown field inside scopeConstraint
    let vault_rules = json!({
        "ok": true,
        "items": [{
            "id": "rule-1",
            "botScope": {"kind": "global", "legacyScopeTag": "v1"},
            "capability": "local.file.write",
            "scopeConstraint": {"kind": "exact_path", "path": "/tmp/demo", "legacyFlag": true},
            "decision": "allow_always",
            "createdAt": "2026-12-01T00:00:00Z",
            "matchCount": 1,
            "revision": 1,
            "source": {"kind": "local_user"}
        }]
    });
    let vr: responses::VaultRules = serde_json::from_value(vault_rules).unwrap();
    assert_eq!(vr.items.unwrap().len(), 1);
}

#[test]
fn roster_get_keeps_the_committed_binding_and_availability() {
    let row = json!({"id":"test","name":"Fixture","description":"local",
        "runtimeInstanceId":"acp-b","modelId":"gemini-4-neon","reasoningEffort":"xhigh",
        "state":"connected","available":true});
    let wire = json!({"ok":true,"workspaceId":"w","registrationId":"r","revision":1,
        "allowChatRosterEdit":true,"items":[row]});
    let view: responses::RosterViewResult = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(json!(view), wire);
}

#[test]
fn roster_patch_keeps_the_discriminated_edit_and_full_receipt() {
    let item = json!({"id":"test","name":"Fixture","description":"local",
        "runtimeInstanceId":"acp-b","modelId":"auto"});
    for edit in [
        json!({"action":"upsert","item":item}),
        json!({"action":"remove","id":"test"}),
        json!({"action":"setEditAllowed","allowed":false}),
    ] {
        let wire = json!({"workspaceId":"w","registrationId":"r","operationId":"o","expectedRevision":1,"edit":edit});
        let patch: responses::RosterPatchParams = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(json!(patch), wire);
    }
    let receipt = json!({"ok":true,"workspaceId":"w","registrationId":"r","operationId":"o",
        "rosterRevision":2,"action":"update","profileId":"test","item":item,
        "changed":true,"replayed":false,"allowChatRosterEdit":true,"state":"connected"});
    let result: responses::RosterPatchResult = serde_json::from_value(receipt.clone()).unwrap();
    assert_eq!(json!(result), receipt);
}

#[test]
fn directory_v1_golden() {
    use crate::directory::*;
    let data: Value = serde_json::from_str(include_str!("directory.golden.json")).unwrap();
    fn roundtrip<T: DeserializeOwned + Serialize>(input: &Value) {
        let item: T = serde_json::from_value(input.clone()).unwrap();
        assert_eq!(json!(item), *input);
    }
    roundtrip::<DirectoryRead>(&data["read"]);
    roundtrip::<DirectoryView>(&data["view"]);
    roundtrip::<DirectoryView>(&data["locked"]);
    roundtrip::<DirectoryMutation>(&data["write"]);
    roundtrip::<DirectoryResult>(&data["result"]);
}
