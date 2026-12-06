export type OnboardingStep = 'connect-model' | 'create-bot';

export function botOnboardingStep(input: {
  readonly hasModel: boolean;
  readonly botCount: number;
  readonly ready: boolean;
}): OnboardingStep | null {
  if (!input.ready) return null;
  if (!input.hasModel) return 'connect-model';
  if (input.botCount === 0) return 'create-bot';
  return null;
}
