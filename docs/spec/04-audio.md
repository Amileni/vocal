# Audio

48 kHz partout, `f32` en interne. Rééchantillonner si le périphérique impose une autre fréquence.

## Profils (réglés par salon)

| Profil | Canaux | Débit | Trame | Application Opus | FEC | DRED |
| --- | --- | --- | --- | --- | --- | --- |
| `Voice` (défaut) | 1 | 96 kb/s | 10 ms | VOIP | non | non |
| `LowLatency` | 1 | 96 kb/s | 5 ms | RESTRICTED_LOWDELAY | non | non |
| `Eco` | 1 | 32 kb/s | 20 ms | VOIP | oui, pertes 5 % | non |
| `Music` | 2 | 192 kb/s | 20 ms | AUDIO | non | non |
| `Lossy` | 1 | 48 kb/s | 20 ms | VOIP | oui, pertes 20 % | phase ultérieure |

VBR, complexité 10. Charge maximale d'un paquet : 1000 octets (limite du datagramme) ; donc au
plus 384 kb/s en trames de 20 ms.

## Interfaces (`crates/audio`)

```rust
pub trait CaptureBackend: Send {
    fn start(&mut self, channels: u16, sink: rtrb::Producer<f32>) -> Result<(), AudioError>;
    fn stop(&mut self);
}
pub trait PlaybackBackend: Send {
    fn start(&mut self, channels: u16, source: rtrb::Consumer<f32>) -> Result<(), AudioError>;
    fn stop(&mut self);
}
```

Backends : `FileCapture` / `FileSink` (WAV, pour les tests et la CI) ; `Wasapi*` et `Cpal*` sous
`cfg(windows)`.

## Windows

- Mode par défaut : WASAPI partagé avec `IAudioClient3`, à la plus petite période acceptée par
  le pilote, fil enregistré auprès de MMCSS (« Pro Audio »).
- Repli automatique sur `cpal` si l'ouverture échoue, avec la raison dans le journal.
- Mode exclusif : option désactivée par défaut.
- Périphérique débranché ou changé : rouvrir sans redémarrer l'application.

## Tampon de gigue (un par émetteur)

- Cible initiale 20 ms, minimum une trame, maximum 120 ms.
- Cible adaptative : 95e centile de la gigue d'arrivée sur 2 s, plus une trame.
- Doublon ou paquet en retard : ignoré. Dépassement du maximum : retirer les plus anciens.
- Trou : utiliser le FEC du paquet suivant s'il est là, sinon masquage Opus, au plus 100 ms,
  puis silence.
- Après le drapeau « fin de prise de parole » : silence, sans masquage.
- Séquence et horodatage rebouclent sans erreur.

## Traitements (phase 2)

Suppression de bruit (`nnnoiseless`), gain automatique, annulation d'écho : chacun désactivable,
tous coupés par un seul bouton et toujours coupés en profil `Music`. Détection de voix avec
seuil réglable et maintien de 200 ms. Push-to-talk par raccourci global.
