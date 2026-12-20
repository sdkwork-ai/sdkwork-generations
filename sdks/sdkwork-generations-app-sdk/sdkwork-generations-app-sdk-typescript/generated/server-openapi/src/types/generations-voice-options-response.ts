import type { SpeechOptions } from './speech-options';

export interface GenerationsVoiceOptionsResponse {
  code: 0;
  data: unknown & SpeechOptions;
  /** Server-owned request correlation id. */
  traceId: string;
}
