import assert from 'node:assert/strict';

const BASE_URL = (process.env.PEER_SKILLHUB_BASE_URL || 'https://lightmake.site').replace(/\/+$/, '');

async function fetchJson(endpoint) {
  const response = await fetch(`${BASE_URL}${endpoint}`, {
    headers: { Accept: 'application/json' },
  });
  if (!response.ok) {
    throw new Error(`SkillHub HTTP ${response.status} for ${endpoint}`);
  }
  return response.json();
}

const samples = [
  { namespace: 'tencent-adm', slug: 'tencent-docs', version: '1.0.41' },
];

for (const sample of samples) {
  const encodedSlug = encodeURIComponent(sample.slug);
  const encodedNs = encodeURIComponent(sample.namespace);
  const encodedVersion = encodeURIComponent(sample.version);
  const [detailResponse, signatureResponse] = await Promise.all([
    fetchJson(`/api/v1/skills/${encodedNs}/${encodedSlug}`),
    fetchJson(`/api/v1/skills/${encodedNs}/${encodedSlug}/versions/${encodedVersion}/signature`),
  ]);
  const detail = detailResponse?.data ?? detailResponse;
  const installIdentity = {
    namespace: detail?.namespace ?? sample.namespace,
    slug: detail?.slug ?? sample.slug,
    publisher: detail?.publisher?.user_name ?? detail?.publisherUserName ?? detail?.publisher ?? '',
  };
  const signature = signatureResponse?.data ?? signatureResponse;
  assert.equal(signature?.signed, true, `${sample.slug}: version is not signed`);
  assert.equal(typeof signature.payload, 'string', `${sample.slug}: signature payload is missing`);
  const payload = JSON.parse(signature.payload);

  assert.equal(installIdentity.namespace, sample.namespace, `${sample.slug}: detail namespace mismatch`);
  assert.equal(installIdentity.slug, sample.slug, `${sample.slug}: detail slug mismatch`);
  assert.equal(payload.publisher_user_name, installIdentity.publisher, `${sample.slug}: signed publisher mismatch`);
  assert.equal(payload.skill_slug, sample.slug, `${sample.slug}: signed slug mismatch`);
  assert.equal(payload.skill_version, sample.version, `${sample.slug}: signed version mismatch`);
  assert.notEqual(installIdentity.namespace, installIdentity.publisher, `${sample.slug}: sample no longer exercises an alias namespace`);

  console.log(JSON.stringify({
    sample,
    detailPublisher: installIdentity.publisher,
    signedPublisher: payload.publisher_user_name,
    aliasNamespaceConfirmed: true,
  }));
}
