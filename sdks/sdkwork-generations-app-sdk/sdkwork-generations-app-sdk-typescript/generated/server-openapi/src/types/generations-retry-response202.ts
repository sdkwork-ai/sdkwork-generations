import type { GenerationRecord } from './generation-record';

export interface GenerationsRetryResponse202 {
  code: 0;
  data: unknown & { item: GenerationRecord; };
  /** Server-owned request correlation id. */
  traceId: string;
}
