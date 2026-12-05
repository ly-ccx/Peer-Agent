import snapshot from './model-pricing-catalog.json' with { type: 'json' };

type ReferenceRates = Readonly<Partial<Record<'input' | 'output' | 'cacheRead' | 'cacheWrite', string>>>;
interface CurrencyRule {
  readonly currency: string;
  readonly effectiveFrom: string;
  readonly effectiveUntil?: string;
  readonly rates: Readonly<Partial<Record<keyof ReferenceRates, string | { readonly base: string }>>>;
}
interface CatalogModel {
  readonly provider: string;
  readonly id: string;
  readonly name?: string;
  readonly context?: number;
  readonly maxOutput?: number;
  readonly vision?: boolean;
  readonly reasoning?: boolean;
  readonly effort?: readonly string[];
  readonly reference?: ReferenceRates;
  readonly cny?: readonly CurrencyRule[];
}

/** Display metadata only. Core settles requests against the source JSON. */
export const bundledModelPricingCatalog: {
  readonly catalogVersion: string;
  readonly models: readonly CatalogModel[];
} = snapshot;
