export interface SpeechVoiceOption {
  id: string;
  catalogKey: string;
  voiceId: string;
  displayName: string;
  vendorCode: string;
  vendor: string;
  voiceKind: string;
  provisioningMode: string;
  primaryLocale?: string;
  gender?: string;
  styles?: string[];
  roles?: string[];
  previewAudioUrl?: string;
  vendorListEndpoint?: string;
  wireParameter?: string;
  boundModels?: string[];
  defaultForModels?: string[];
  selectable: boolean;
  dynamicLibrary: boolean;
}
