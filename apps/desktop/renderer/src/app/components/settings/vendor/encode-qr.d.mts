export function encode(text: string, options: Readonly<{ border: number; ecc: 'L' | 'M' | 'Q' | 'H' }>): {
  readonly size: number;
  readonly data: readonly (readonly boolean[])[];
};
