import type { SpeechModelOption } from './speech-model-option';

export interface SpeechProviderOption {
  vendor: string;
  default?: boolean;
  models?: SpeechModelOption[];
}
