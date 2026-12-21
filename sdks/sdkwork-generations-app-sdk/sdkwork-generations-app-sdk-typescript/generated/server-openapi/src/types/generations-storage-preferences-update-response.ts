import type { GenerationStoragePreference } from './generation-storage-preference';

export interface GenerationsStoragePreferencesUpdateResponse {
  code: 0;
  data: unknown & { item: GenerationStoragePreference; };
  /** Server-owned request correlation id. */
  traceId: string;
}
