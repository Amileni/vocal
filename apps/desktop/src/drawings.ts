// The drawings of `assets/avatars`, offered as profile pictures.
import type { Drawing } from "./api";
import cactus from "../../../assets/avatars/cactus.svg";
import cassette from "../../../assets/avatars/cassette.svg";
import gamepad from "../../../assets/avatars/gamepad.svg";
import light from "../../../assets/avatars/light.svg";
import moon from "../../../assets/avatars/moon.svg";
import plane from "../../../assets/avatars/plane.svg";
import tea from "../../../assets/avatars/tea.svg";
import vinyl from "../../../assets/avatars/vinyl.svg";

export const DRAWINGS: { name: Drawing; label: string; url: string }[] = [
  { name: "moon", label: "Moon over the sea", url: moon },
  { name: "cactus", label: "Cactus", url: cactus },
  { name: "cassette", label: "Cassette", url: cassette },
  { name: "plane", label: "Paper plane", url: plane },
  { name: "gamepad", label: "Gamepad", url: gamepad },
  { name: "tea", label: "Cup of tea", url: tea },
  { name: "light", label: "Lighthouse", url: light },
  { name: "vinyl", label: "Vinyl record", url: vinyl },
];
