import type { SpeechOptions } from './speech-options';

export interface GenerationsVoiceListResponse {
  code: 0;
  data: unknown & SpeechOptions;
  /** Server-owned request correlation id. */
  traceId: string;
}
