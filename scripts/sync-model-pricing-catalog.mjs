// Run with --version YYYY-MM-DD. Pass both source paths for a network-free rebuild.
import { createHash } from 'node:crypto';
import { readFile, rename, writeFile } from 'node:fs/promises';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';

const modelsUrl = 'https://models.dev/api.json';
const genaiUrl = 'https://raw.githubusercontent.com/pydantic/genai-prices/main/prices/new_data/v2/data.json';
const bundled = (name) => fileURLToPath(new URL(`../packages/protocol/src/${name}.json`, import.meta.url));
const digest = (value) => createHash('sha256').update(value).digest('hex');
const modelsProviders = new Set([
  'alibaba', 'alibaba-cn', 'amazon-bedrock', 'anthropic', 'azure', 'deepseek', 'google',
  'google-vertex', 'moonshotai', 'moonshotai-cn', 'openai', 'openrouter', 'opencode-go',
  'xai', 'zai', 'zhipuai',
]);
const genaiProviders = new Map([
  ['anthropic', 'anthropic'], ['google', 'google'], ['openai', 'openai'],
  ['moonshotai', 'moonshotai'], ['x-ai', 'xai'], ['zai', 'zai'],
]);
// The upstream USD tables for these direct channels may contain converted CNY prices.
const domesticProviders = new Set(['alibaba-cn', 'moonshotai-cn', 'zhipuai', 'deepseek']);
const dimensions = {
  input_mtok: 'input', output_mtok: 'output', cache_read_mtok: 'cacheRead',
  cache_write_mtok: 'cacheWrite', input_audio_mtok: 'audioInput',
  output_audio_mtok: 'audioOutput', cache_audio_read_mtok: 'audioCacheRead',
  input_image_mtok: 'imageInput', output_image_mtok: 'imageOutput',
  cache_image_read_mtok: 'imageCacheRead', input_video_mtok: 'videoInput',
  output_video_mtok: 'videoOutput', cache_write_1h_mtok: 'cacheWriteOneHour',
};
const standardDimensions = {
  input: 'input', output: 'output', cache_read: 'cacheRead', cache_write: 'cacheWrite',
};
const date = /^\d{4}-\d{2}-\d{2}$/u;
const ordered = (a, b) => a < b ? -1 : a > b ? 1 : 0;

export function canonicalJson(value) {
  if (Array.isArray(value)) return `[${value.map(canonicalJson).join(',')}]`;
  if (value && typeof value === 'object') {
    return `{${Object.keys(value).sort().map(key => `${JSON.stringify(key)}:${canonicalJson(value[key])}`).join(',')}}`;
  }
  return JSON.stringify(value);
}

function rate(value) {
  if (Number.isFinite(value) && value >= 0) return String(value);
  if (!value || !Array.isArray(value.tiers) || !Number.isFinite(value.base)) return undefined;
  if (value.base < 0 || value.tiers.some(tier => !Number.isSafeInteger(tier.start)
    || tier.start < 0 || !Number.isFinite(tier.price) || tier.price < 0)) return undefined;
  return {
    base: String(value.base),
    tiers: value.tiers.map(tier => ({ above: tier.start, rate: String(tier.price) }))
      .sort((a, b) => a.above - b.above),
  };
}

function rates(values, names) {
  return Object.fromEntries(Object.entries(names).flatMap(([input, output]) => {
    const price = rate(values?.[input]);
    return price === undefined ? [] : [[output, price]];
  }));
}

function rule(raw, tier) {
  const constraint = raw.constraint ?? {};
  if (Object.keys(constraint).some(key => !['start_date', 'end_date'].includes(key))) return [];
  const fields = rates(raw.prices, dimensions);
  if (!Object.keys(fields).length) return [];
  return [{
    ...(constraint.start_date && { effectiveFrom: constraint.start_date }),
    ...(constraint.end_date && { effectiveUntil: constraint.end_date }),
    ...(tier && { tier }),
    rates: fields,
  }];
}

function officialRules(model) {
  const standard = (Array.isArray(model.prices) ? model.prices : [{ prices: model.prices }])
    .flatMap(row => rule(row));
  const variants = (model.price_variants ?? []).flatMap(row => {
    const tier = row.when?.service_tier ?? row.when?.processing ?? row.when?.speed;
    return ['priority', 'flex', 'fast', 'batch'].includes(tier) ? rule(row, tier) : [];
  });
  return [...standard, ...variants];
}

export function compileCatalog(modelsText, genaiText, cnyText, catalogVersion) {
  if (!date.test(catalogVersion)) throw new Error('Use --version YYYY-MM-DD');
  const models = JSON.parse(modelsText);
  const genai = JSON.parse(genaiText);
  const cny = JSON.parse(cnyText);
  const entries = new Map();
  const key = (provider, id) => `${provider}/${id.toLowerCase()}`;
  function entry(provider, id) {
    const lookup = key(provider, id);
    if (!entries.has(lookup)) entries.set(lookup, { provider, id });
    return entries.get(lookup);
  }
  for (const provider of [...modelsProviders].sort()) {
    for (const [id, model] of Object.entries(models[provider]?.models ?? {}).sort(([a], [b]) => ordered(a, b))) {
      const row = entry(provider, id);
      if (model.name && model.name !== id) row.name = model.name;
      if (Number.isSafeInteger(model.limit?.context)) row.context = model.limit.context;
      if (Number.isSafeInteger(model.limit?.output)) row.maxOutput = model.limit.output;
      if (model.modalities?.input?.includes('image')) row.vision = true;
      if (typeof model.reasoning === 'boolean') row.reasoning = model.reasoning;
      const effort = model.reasoning_options?.find(option => option.type === 'effort')?.values;
      if (effort?.length) row.effort = effort;
      const reference = rates(model.cost, standardDimensions);
      if (!domesticProviders.has(provider) && Object.keys(reference).length) row.reference = reference;
    }
  }
  for (const upstream of genai) {
    const provider = genaiProviders.get(upstream.id);
    if (!provider) continue;
    for (const model of upstream.models) {
      const official = officialRules(model);
      if (!official.length) continue;
      const row = entry(provider, model.id);
      if (!row.context && Number.isSafeInteger(model.context_window)) row.context = model.context_window;
      row.official = official;
    }
  }
  for (const { provider, id, aliases = [], currency, ...override } of cny.models) {
    if (!domesticProviders.has(provider) || currency !== 'CNY' || !date.test(override.effectiveFrom)
      || !cny.sources[provider] || !override.rates.input || !override.rates.output) {
      throw new Error(`Invalid CNY rule for ${provider}/${id}`);
    }
    for (const model of new Set([id, ...aliases])) {
      const row = entry(provider, model);
      row.cny ??= [];
      row.cny.push({ ...override, currency });
      row.cny.sort((a, b) => ordered(a.effectiveFrom, b.effectiveFrom));
    }
  }
  const payload = {
    schemaVersion: 1,
    catalogVersion,
    sources: {
      'models.dev': { url: modelsUrl, sha256: digest(modelsText) },
      'genai-prices': { url: genaiUrl, sha256: digest(genaiText) },
      cny: { urls: cny.sources, sha256: digest(cnyText) },
    },
    models: [...entries].sort(([a], [b]) => ordered(a, b)).map(([, row]) => row),
  };
  return { ...payload, sha256: digest(canonicalJson(payload)) };
}

async function source(path, url) {
  if (path) return readFile(path, 'utf8');
  const response = await fetch(url, { signal: AbortSignal.timeout(30_000) });
  if (!response.ok) throw new Error(`${response.status} from ${url}`);
  return response.text();
}

async function main() {
  const { values } = parseArgs({ options: {
    version: { type: 'string' }, models: { type: 'string' }, genai: { type: 'string' },
    cny: { type: 'string' }, output: { type: 'string' },
  } });
  if (!date.test(values.version)) throw new Error('Use --version YYYY-MM-DD');
  const [models, genai, cny] = await Promise.all([
    source(values.models, modelsUrl), source(values.genai, genaiUrl),
    readFile(values.cny ?? bundled('model-pricing-cny-overrides'), 'utf8'),
  ]);
  const output = values.output ?? bundled('model-pricing-catalog');
  const content = `${canonicalJson(compileCatalog(models, genai, cny, values.version))}\n`;
  if (Buffer.byteLength(content) > 400_000) throw new Error('Snapshot exceeds 400 KB');
  const temporary = `${output}.${process.pid}.tmp`;
  await writeFile(temporary, content, { flag: 'wx' });
  await rename(temporary, output);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) await main();
