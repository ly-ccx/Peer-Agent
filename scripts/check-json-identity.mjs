// ADR 179. Inspect just the Rust comparison sites. Storage encoders, transport,
// source versions, JS fixtures and unrelated byte contracts are not equality.
const sites = {
  'project-agent/src/routines': {
    ...Object.fromEntries(['set_runtime_paused', 'create_scoped', 'create_compatibility', 'update_compatibility',
      'mutate_scoped', 'request_cancel_and_notify', 'run_now_scoped'].map(name => [name, ['Operation::new(']])),
    write_guarded: ['guard(tx)?', 'tx.operation(&operation.key)?', 'returnoperation.replay(replay)',
      'operation.fingerprint()?', 'action(tx)?', 'tx.save_operation('],
  },
  'project-agent/src/routines/operation': {
    new: ['sha256_json(&json!([method,target,id]))', 'to_value(payload)'],
    fingerprint: ['JsonIdentityDomain::Routine.fingerprint(self.payload.clone())'],
    replay: ['is_legacy_json_fingerprint(original)', 'self.legacy_fingerprint()?', 'self.fingerprint()?',
      'original!=expected', 'shift_remove("receipt")', 'self.valid_receipt('],
    valid_receipt: ['valid_compatibility('],
    valid_compatibility: ['initialize_compatibility(', 'legacy_projection(', 'compatibility_receipt(&expected,&original)==*result'],
    legacy_fingerprint: ['javascript_json_string(&self.payload)', 'to_string(&self.payload)', 'sha256_hex('],
  },
  'store/src/policy/vault_rules': {
    prepare_vault_choice: ['vault_write(', 'approval_identity::prepare('],
    prepare_vault_approval: ['vault_write(', 'approval_identity::prepare('],
    activate_vault_approval: ['vault_write(', 'Pending::load(tx,operation)', 'pending.matches_decision(decided)',
      'authoritative_approval(decided)', 'pending.revision!=policy.revision', 'rule.scope_constraint!=*observed',
      'store_rule(', 'receipt(tx,operation,&pending.fingerprint,&result)'],
  },
  'store/src/policy/vault_rules/approval_identity': {
    fingerprint: ['JsonIdentityDomain::VaultApproval.fingerprint(request.clone())'],
    check_fingerprint: ['is_legacy_json_fingerprint(stored)', 'hash(request)?', 'fingerprint(request)?', 'stored!=expected'],
    load: ['document(&binding)?', 'is_legacy_json_fingerprint(', 'VaultApproval.recognizes(', 'document(&rule)?'],
    check: ['self.workspace_id!=policy.workspace_id', 'self.parent_conversation_id!=policy.conversation_id',
      'returnErr(StoreError::OutOfScope'],
    check_request: ['request["workspaceId"]!=self.workspace_id', 'check_fingerprint(stored,request)?',
      'returnErr(StoreError::OutOfScope', 'self.check(policy)?', 'check_fingerprint(stored,request)'],
    lookup_record: ['Pending::load(', 'm.remove(OWNER_FIELD)', 'ApprovalOwner::from_approval(&result["approval"])?',
      'owner.check_request(policy,&stored,request)?', 'validate_result(request,&result)?',
      'ApprovalOwner::from_approval(&pending.opened)?', 'owner.check_request(policy,&pending.fingerprint,request)?'],
    approval_replay: ['open_vault_read(', 'lookup_record('],
    vault_approval_pending: ['self.approval_replay('],
    vault_approval_receipt: ['self.approval_replay('],
    prepare: ['lookup_record(', 'store.authoritative_approval(', 'fingerprint(request)?'],
    remember_approval_result: ['vault_write(', 'Cow::Borrowed(value)', 'lookup_record(', 'check_approval_policy(',
      'validate_result(request,value)?', 'authoritative_approval(', 'ApprovalOwner::from_approval(&p.opened)?',
      'stored.to_mut()[OWNER_FIELD]=json!(owner)', 'p.fingerprint', 'receipt(tx,operation,&identity,stored.as_ref())?'],
  },
  'core-rpc/src/project_bot_live/vault_approval': {
    decide_inner: ['remove("remoteDecision")', 'authorize(&row)', 'approval_replay(operation,&params)',
      'ifpending{', 'vault_approval_receipt(', 'remember_approval_result(', 'prepare_vault_approval(',
      'settle_live_approval(', 'prepare_vault_choice(', 'remember_approval_result('],
  },
  'core-rpc/src/server': {
    operation_command: ['"routine.set_runtime_paused"', '"routine.create"', '"routine.update"', '"routine.cancel"',
      '"routine.run_now"', 'PROJECT_BOT_DECIDE_APPROVAL', 'explicit_vault_choice(params)'],
  },
  'protocol/src/model_auth': {
    same_model_config: ['without_hints(left)', 'without_hints(right)', 'javascript_json_string(&left)?',
      'javascript_json_string(&right)?', 'left!=right', 'get("customHeaders")', 'a.iter().eq(b.iter())', 'f64::to_bits'],
  },
  'runtime/src/model_config/binding': {
    validate_value: ['unique(', 'same_model_config(current,original)==Ok(true)', 'matches("channels"', 'matches("models"'],
    validate: ['read_binding(', 'validate_value('],
    transaction: ['binding_transaction(', 'validate_value(&guard.snapshot().value)?'],
  },
  'runtime/src/model_auth': {
    validate_value: ['Self::channel(', 'same_model_config(&current,&self.channel)!=Ok(true)'],
    validate: ['read_binding(', 'validate_value('],
    transaction: ['binding_transaction(', 'validate_value(&guard.snapshot().value)?'],
  },
  'store/src/model_config': {
    begin_binding: ['begin_snapshot(timeout,cancel,true)'],
    decode: ['ifbinding{peer_protocol::decode_operation_bounded'],
  },
  'runtime/src/model_config': {
    read_binding: ['read_config(path,true)'],
    read_config: ['ifbinding{peer_protocol::decode_operation_bounded'],
  },
  'client-core/src/mirror/logical': {
    decode_answers: ['decode_operation_json('],
    from_body: ['decode_answers(', 'get("answers")', 'from_value('],
    enqueue_logical: ['from_body(&bytes)?', 'TransactionBehavior::Immediate', 'if!added{',
      'from_body(body)', 'original.operation_id!=m.operation_id', 'original!=candidate', 'tx.commit()?'],
  },
  'mobile-ffi/src/logical': { enqueue_logical_v2: ['decode_answers(', 'transpose()', 'enqueue_logical('] },
  'runtime/src/conversation_host/tool': {
    verifier_observation: ['outcome.status!="success"', 'outcome.not_dispatched', '!outcome.ended',
      'Value::from(capability)', 'args.clone()', 'outcome.output.clone()', 'VerifierObservation.fingerprint(facts)'],
    complete_tool: ['lease.is_verifier()', 'verifier_observation(&capability,&args,&outcome)?', 'worker.observe(observation)'],
  },
  'runtime/src/conversation_host/readonly_worker': {
    observe: ['seen_observations.record('],
    record: ['if!self.0.contains(&fact){', 'VERIFIER_PROGRESS_HISTORY', 'pop_front()', 'push_back(fact)', '*expires=', 'VERIFIER_IDLE'],
  },
};

export const identityFiles = Object.keys(sites).map(name => 'crates/peer-' + name + '.rs');

// Keep literals whole (including SQL), skip nested block comments and distinguish
// character literals from lifetimes. Balanced braces then delimit individual fns.
function tokenize(source) {
  const lexer = /\s+|\/\/[^\n]*|\/\*|(?:br|r)(#*)"[^]*?"\1|b?"(?:\\[^]|[^"\\])*"|b?'(?:\\[^]|[^'\\])'|\w+|::|!=|==|[^]/gy;
  const tokens = [];
  for (let m; (m = lexer.exec(source));) {
    if (m[0] === '/*') {
      const delimiters = /\/\*|\*\//g;
      delimiters.lastIndex = lexer.lastIndex;
      for (let depth = 1; depth;) {
        const next = delimiters.exec(source);
        if (!next) throw Error('unclosed block comment');
        depth += next[0] === '/*' ? 1 : -1;
      }
      lexer.lastIndex = delimiters.lastIndex;
    } else if (!/^(?:\s|\/\/)/.test(m[0])) tokens.push(m[0]);
  }
  return tokens;
}

function end(tokens, start, open, close) {
  let depth = 0;
  for (let i = start; i < tokens.length; i++) {
    if (tokens[i] === open) depth++;
    if (tokens[i] === close && --depth === 0) return i;
  }
  throw Error('unclosed ' + open);
}

function production(tokens) {
  const result = [];
  for (let i = 0; i < tokens.length; i++) {
    if (tokens[i] === '#' && tokens[i + 1] === '[') {
      const j = end(tokens, i + 1, '[', ']');
      if (/^(?:cfg\(test\)|(?:tokio::)?test(?:\(.*\))?)$/.test(tokens.slice(i + 2, j).join(''))) {
        i = j + 1;
        while (i < tokens.length && tokens[i] !== '{' && tokens[i] !== ';') i++;
        if (tokens[i] === '{') i = end(tokens, i, '{', '}');
        continue;
      }
    }
    result.push(tokens[i]);
  }
  return result;
}

function functions(source) {
  const tokens = production(tokenize(source));
  const aliases = new Map();
  for (let i = 0; i < tokens.length; i++) {
    if (tokens[i] !== 'use') continue;
    for (; i < tokens.length && tokens[i] !== ';'; i++) {
      if (tokens[i] === 'as') aliases.set(tokens[i + 1], tokens[i - 1]);
    }
  }
  const bodies = [];
  for (let i = 0; i < tokens.length; i++) {
    if (tokens[i] !== 'fn') continue;
    const name = tokens[++i];
    while (i < tokens.length && tokens[i] !== '{' && tokens[i] !== ';') i++;
    if (tokens[i] !== '{') continue;
    const j = end(tokens, i, '{', '}');
    bodies.push([name, tokens.slice(i + 1, j).map(t => aliases.get(t) ?? t)]);
    i = j;
  }
  return bodies;
}

function unsafeComparison(fn, tokens) {
  // Exact pre-existing exceptions. Neither a whole file nor a function name
  // licenses an extra codec or a fallback for a failed new comparison.
  let body = tokens.join(' ');
  if (fn === 'create_scoped' || fn === 'create_compatibility') {
    body = body.replace('Uuid :: new_v4 ( ) . to_string ( )', '');
  }
  if (fn === 'decide_inner') {
    body = body.replaceAll(/(?:params \[ "decision" \]|row \[ "state" \]) \. as_str \( \) \. unwrap_or_default \( \)/g, '')
      .replace('parse_iso_ms ( & now_iso ( ) ) . unwrap_or_default ( )', '');
  }
  if (fn === 'new') body = body.replace('sha256_json ( & json ! ( [ method , target , id ] ) )', '');
  if (fn === 'check_fingerprint') body = body.replace('hash ( request ) ?', '');
  if (fn === 'legacy_fingerprint') body = body.replace('javascript_json_string ( & self . payload )', '')
    .replace('to_string ( & self . payload )', '').replace('sha256_hex ( encoded . as_bytes ( ) )', '');
  if (fn === 'same_model_config') for (const side of ['left', 'right']) {
    body = body.replace('javascript_json_string ( & ' + side + ' ) ? ;', '');
  }
  if (fn === 'complete_tool') {
    // Unrelated source-version hashing and Evidence serialization follow this block.
    body = body.slice(body.indexOf('let observation ='), body.indexOf('let mut result ='));
  }
  return /\b(?:to_string(?:_pretty)?|to_vec(?:_pretty)?|to_writer|to_writer_pretty|javascript_json_string|model_config_binding|sha256_json|sha256_hex|hash|digest|unwrap_or_default) \(/.test(body)
    || /\b(?:dbg !|Debug :: fmt|format ! \( "\{[a-zA-Z_]+\}")/.test(body)
    || /\b(?:format|format_args) ! \( "(?:[^"]*:\S*\?|\{\})/.test(body)
    || /\bbody\s*(?:=|IS\b)|(?:\?|excluded\.body)\s*=\s*body\b/i.test(body);
}

export function checkJsonIdentity(read, files = identityFiles) {
  const failures = [];
  for (const file of new Set([...identityFiles, ...files])) {
    const source = read(file);
    const spec = sites[file.slice('crates/peer-'.length, -3)];
    if (!spec && !source.includes('JsonIdentityDomain')) continue;
    const bodies = functions(source);
    for (const [fn, tokens] of bodies) {
      const producers = tokens.filter((token, i) => token === 'fingerprint' && tokens[i + 1] === '('
        && (tokens[i - 1] === '.' || tokens[i - 2] === 'JsonIdentityDomain'));
      const expected = ['fingerprint', 'verifier_observation', 'replay'].includes(fn) && spec?.[fn] ? 1 : 0;
      if (source.includes('JsonIdentityDomain') && producers.length > expected) {
        failures.push(file + '::' + fn + ' undeclared identity producer, register its domain and tests');
      }
    }
    for (const [fn, steps] of Object.entries(spec ?? {})) {
      const found = bodies.filter(([name]) => name === fn);
      const location = file + '::' + fn;
      if (found.length !== 1) {
        failures.push(location + ' missing or ambiguous comparison owner');
        continue;
      }
      const tokens = found[0][1];
      const text = tokens.join('');
      let offset = 0;
      for (const step of steps) {
        const at = text.indexOf(step, offset);
        if (at < 0) {
          failures.push(location + ' missing ordered check ' + step);
          break;
        }
        offset = at + step.length;
      }
      if (unsafeComparison(fn, tokens)) failures.push(location + ' byte comparison or fallback in semantic identity');
    }
  }
  return failures;
}
