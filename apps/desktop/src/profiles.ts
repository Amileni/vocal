/** Audio profiles of a channel (docs/spec/04-audio.md), with what they are for. */
export const PROFILES: { value: string; label: string; use: string }[] = [
  { value: "voice", label: "Voice", use: "conversation, the right choice for most channels" },
  { value: "lowLatency", label: "Low latency", use: "shortest delay, for fast games on a good network" },
  { value: "eco", label: "Eco", use: "less data, for slow connections" },
  { value: "music", label: "Music", use: "stereo, without voice processing" },
  { value: "lossy", label: "Lossy", use: "for connections that lose packets" },
];

export function profileLabel(profile: string): string {
  return PROFILES.find((p) => p.value === profile)?.label ?? profile;
}
