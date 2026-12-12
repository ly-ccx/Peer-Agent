function resolveLocale(session) {
    return typeof session.locale === 'string' ? session.locale : undefined;
}
function defaultDataLevel(call) {
    return call.dataLevel ?? 'D0_public';
}
export function createNodeRuntimeHostAdapter(options) {
    if (!options?.providerExecutor || typeof options.providerExecutor.execute !== 'function') {
        throw new TypeError('Node Runtime Host Adapter requires providerExecutor.execute.');
    }
    if (!options.sessionProvider || typeof options.sessionProvider.getSession !== 'function') {
        throw new TypeError('Node Runtime Host Adapter requires sessionProvider.getSession.');
    }
    if (!options.resultFactory
        || typeof options.resultFactory.createPermissionGrant !== 'function'
        || typeof options.resultFactory.createFailedResult !== 'function') {
        throw new TypeError('Node Runtime Host Adapter requires resultFactory grant and failure adapters.');
    }
    return {
        hookRunner: options.hookRunner,
        executeProvider: async (request, context) => {
            const call = request.call;
            const session = options.sessionProvider.getSession();
            const locale = resolveLocale(session);
            const signal = context.signal;
            const reason = signal?.aborted ? 'execution_cancelled' : options.executionGate?.(request, context);
            if (reason)
                return {
                    call, grant: options.resultFactory.createPermissionGrant({ toolCallId: call.toolCallId, granted: false, scope: call.capabilityId }),
                    result: { ...options.resultFactory.createFailedResult({ call, locale, reason, dataLevel: defaultDataLevel(call) }),
                        status: signal?.aborted ? 'cancelled' : 'denied' },
                };
            const execution = await options.providerExecutor.execute(request, {
                ...context,
                locale,
                session,
                workspaceRoot: context.workspaceRoot ?? options.workspaceRoot,
                sessionId: request.sessionId,
                projectionId: request.projectionId,
                conversationId: request.conversationId,
            });
            return execution ?? {
                call,
                grant: options.resultFactory.createPermissionGrant({
                    toolCallId: call.toolCallId,
                    granted: false,
                    scope: call.capabilityId,
                }),
                result: options.resultFactory.createFailedResult({
                    call,
                    locale,
                    reason: 'unsupported_local_capability',
                    dataLevel: defaultDataLevel(call),
                }),
            };
        },
        approvalPort: {
            requestApproval: async (approvalRequest, context) => {
                const call = approvalRequest.call;
                const requestPermission = context.requestPermission
                    ?? options.requestPermission;
                const approval = typeof requestPermission === 'function'
                    ? await requestPermission({
                        tool: call.capabilityId,
                        toolName: typeof call.displayName === 'string' ? call.displayName : call.capabilityId,
                        capabilityId: call.capabilityId,
                        args: approvalRequest.args,
                        workspacePath: approvalRequest.workspacePath ?? options.workspaceRoot,
                        reason: approvalRequest.reason,
                        confirmation: {
                            kind: 'hook-approval',
                            reason: 'hook_approval_required',
                            hookEvent: 'PreToolUse',
                        },
                        scope: {
                            kind: 'hook-approval',
                            capabilityId: call.capabilityId,
                        },
                        riskLevel: call.riskLevel ?? 'L3_external_write',
                        dataLevel: defaultDataLevel(call),
                    })
                    : null;
                return {
                    decision: approval?.granted ? 'allow' : approval ? 'deny' : 'ask',
                    approval,
                };
            },
        },
        createBlockedExecution: ({ request, decision, reason, approval }) => {
            const call = request.call;
            const session = options.sessionProvider.getSession();
            const resolvedApproval = approval?.approval;
            const failureReason = decision === 'deny' && !resolvedApproval
                ? 'hook_denied'
                : resolvedApproval?.reason || reason;
            return {
                call,
                grant: resolvedApproval?.grant ?? options.resultFactory.createPermissionGrant({
                    toolCallId: call.toolCallId,
                    granted: false,
                    scope: call.capabilityId,
                }),
                result: options.resultFactory.createFailedResult({
                    call,
                    locale: resolveLocale(session),
                    reason: failureReason,
                    dataLevel: defaultDataLevel(call),
                }),
            };
        },
        appendHookEvidence: options.appendHookEvidence
            ? (result, records, finalDecision) => options.appendHookEvidence(result, records, finalDecision)
            : undefined,
    };
}
