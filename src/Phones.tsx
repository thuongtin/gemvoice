// Settings > Phones: turn the phone link on, pair an Android phone with a QR
// code (or its one-time code) and forget paired phones. A paired phone is a
// microphone for this computer: the text is pasted here, as with the hotkey.

import { Canvas, type CanvasRenderingContext2D, cleanup, signal, Text, View } from "nsh";
import { GemVoicePhones, type Pairing, type PhonesInfo } from "gemvoice-native";
import { ago } from "./format";
import { pairingLeft, phoneLine, QR_QUIET, qrDark } from "./phoneLink";
import { fail } from "./state";
import { Badge, Btn, Card, Dot, Toggle } from "./ui";

/** How often the card reads the link again (phones connect, codes expire). */
const REFRESH_MS = 1500;
const QR_PX = 184;

export function PhonesCard() {
  const info = signal<PhonesInfo | null>(null);
  const now = signal(Date.now());
  const busy = signal(false);
  const refresh = () =>
    GemVoicePhones.status()
      .then((next) => {
        info.set(next);
        now.set(Date.now());
      })
      .catch(fail);
  refresh();
  const timer = setInterval(refresh, REFRESH_MS);
  cleanup(() => clearInterval(timer));

  const enabled = () => info()?.enabled ?? false;
  const pairing = () => info()?.pairing ?? null;
  const phones = () => info()?.phones ?? [];
  const run = (action: () => Promise<unknown>) => {
    busy.set(true);
    action()
      .catch(fail)
      .finally(() => {
        busy.set(false);
        refresh();
      });
  };
  const setEnabled = (on: boolean) => run(() => GemVoicePhones.setEnabled(on).then((next) => info.set(next)));
  const pair = () => run(() => GemVoicePhones.startPairing());
  const stopPairing = () => {
    GemVoicePhones.cancelPairing();
    refresh();
  };

  return (
    <Card title="Phones" aside={enabled() ? <Badge label={`${phones().length} paired`} tone="teal" /> : null}>
      <Toggle
        label="Dictate from an Android phone"
        hint="A paired phone on the same Wi-Fi or tailnet becomes a microphone for this computer: hold to talk on the phone and the text lands in the field focused here. Nothing listens on public networks."
        checked={enabled()}
        onChange={setEnabled}
      />
      {enabled() ? (
        <View class="gap-3.5">
          {info()?.error ? <Text class="text-xs text-amber-ink">{info()?.error ?? ""}</Text> : null}
          <Text class="select-text font-mono text-xs text-ink-3">
            {(info()?.addresses ?? []).length > 0
              ? `Listening on ${(info()?.addresses ?? []).join(", ")}`
              : "No Wi-Fi, Ethernet or Tailscale address yet"}
          </Text>
          {pairing() ? (
            <PairingPanel pairing={pairing() as Pairing} now={now()} onDone={stopPairing} />
          ) : (
            <View class="flex-row items-center gap-2.5">
              <Btn testID="pair-phone" label="Pair a Phone" tone="primary" disabled={busy()} onPress={pair} />
              <Text class="flex-1 text-xs text-ink-3">Shows a QR code for the GemVoice app on the phone.</Text>
            </View>
          )}
          <Each of={phones()} key={(phone) => phone.id}>
            {(phone) => (
              <View class="flex-row items-center gap-3 border-t border-line pt-3">
                <Dot tone={phone().connected ? "gem" : "amber"} />
                <View class="flex-1 gap-0.5">
                  <Text class="text-sm font-medium text-ink">{phone().name}</Text>
                  <Text class="text-xs text-ink-3">
                    {phoneLine(phone().connected, phone().seenMs, (ms) => ago(ms, now()))}
                  </Text>
                </View>
                <Btn
                  label="Forget"
                  tone="quiet"
                  disabled={busy()}
                  onPress={() => run(() => GemVoicePhones.forget(phone().id))}
                />
              </View>
            )}
          </Each>
        </View>
      ) : null}
    </Card>
  );
}

function PairingPanel(props: { pairing: Pairing; now: number; onDone: () => void }) {
  const draw = (cx: CanvasRenderingContext2D) => {
    const size = props.pairing.qrSize;
    const cell = QR_PX / (size + QR_QUIET * 2);
    cx.fillStyle = "#FFFFFF";
    cx.fillRect(0, 0, QR_PX, QR_PX);
    cx.fillStyle = "#000000";
    for (const [x, y] of qrDark(size, props.pairing.qr)) {
      cx.fillRect((x + QR_QUIET) * cell, (y + QR_QUIET) * cell, cell + 0.25, cell + 0.25);
    }
  };
  return (
    <View class="flex-row flex-wrap items-center gap-5 rounded-lg bg-well p-4">
      <Canvas
        testID="pairing-qr"
        accessibilityLabel="Pairing QR code"
        class="rounded-md"
        style={{ width: QR_PX, height: QR_PX }}
        draw={draw}
      />
      <View class="gap-2" style={{ flexGrow: 1, flexShrink: 1, flexBasis: 200 }}>
        <Text class="text-sm font-medium text-ink">Scan with GemVoice on the phone</Text>
        <Text class="text-xs leading-normal text-ink-3">Or type this one-time code there:</Text>
        <Text testID="pairing-code" class="select-text font-mono text-[22px] font-semibold tracking-wider text-ink">
          {props.pairing.code}
        </Text>
        <Text class="text-xs text-ink-3">Expires in {pairingLeft(props.pairing.expiresMs, props.now)}</Text>
        <View class="flex-row">
          <Btn label="Done" tone="outline" onPress={props.onDone} />
        </View>
      </View>
    </View>
  );
}
