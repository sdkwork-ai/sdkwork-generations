import type { SpeechDefaults } from './speech-defaults';
import type { SpeechProviderOption } from './speech-provider-option';
import type { SpeechVoiceOption } from './speech-voice-option';

export interface SpeechOptions {
  defaults: SpeechDefaults;
  providers: SpeechProviderOption[];
  voices: SpeechVoiceOption[];
}
