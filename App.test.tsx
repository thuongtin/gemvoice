import { describe, expect, open, test } from "nsh/test";

const ENTRY = {
  id: "h1",
  timestampMs: 1_765_000_000_000,
  kind: "dictation",
  mode: "vocabulary",
  model: "gemini-transcribe-1",
  durationMs: 4200,
  latencyMs: 900,
  audioTokens: 105,
  outputTokens: 20,
  costUsd: 0.00028,
  transcript: "Deploy the Kubernetes cluster tomorrow",
  languageCode: "en",
  sourceName: null,
  truncated: false,
  transport: "live",
};

const PREFS = {
  hotkeyMode: "hold",
  dictationMode: "live",
  tinyAsr: false,
  tinyLanguage: "",
  microphone: null,
  pasteMethod: "paste",
  restoreClipboard: true,
  ducking: true,
  duckPercent: 50,
  launchAtLogin: false,
  smartFormatting: true,
  fieldContextEnabled: true,
  autoLearnVocabulary: true,
  smartRules: [],
  languageCodes: ["vi", "en"],
  silenceThresholdDbfs: -50,
  hudPosition: "bottom",
  historyLimit: 500,
  debugLogging: true,
};

const PHONES_OFF = { enabled: false, port: 47832, addresses: [], error: null, phones: [], pairing: null };

/** Calls the app made to the faked native module, by method. */
type Calls = Record<string, unknown[][]>;

/** A faked native call that records its arguments. */
function record(calls: Calls, name: string, answer: unknown = null) {
  return async (...args: unknown[]) => {
    (calls[name] ??= []).push(args);
    return answer;
  };
}

function fakes(calls: Calls) {
  const record =
    (name: string, answer: unknown = null) =>
    async (...args: unknown[]) => {
      (calls[name] ??= []).push(args);
      return answer;
    };
  return {
    "gemvoice-native": {
      // Never resolves: the UI keeps its empty status, so tests do not depend on the engine.
      "GemVoice.status": () => new Promise(() => undefined),
      "GemVoice.meterSample": () => new Promise(() => undefined),
      "GemVoice.prefs": PREFS,
      "GemVoice.suggestions": [],
      "GemVoice.recentApp": "code.exe",
      "GemVoice.ruleTarget": "category:code",
      "GemVoice.resolveSuggestion": record("resolveSuggestion"),
      "GemVoice.savePrefs": record("savePrefs", PREFS),
      "GemVoice.history": [ENTRY],
      "GemVoice.historyPage": [ENTRY],
      "GemVoice.historyHealth": { acceptedRevision: 0, durableRevision: 0, failed: false },
      "GemVoice.hudFeedback": () => new Promise(() => undefined),
      "GemVoice.earlierEntries": [{ ...ENTRY, id: "h0", transcript: "Earlier fixture" }],
      "GemVoice.vocabulary": [
        { id: "t1", term: "Kubernetes", enabled: true, source: "manual", createdMs: 1, soundsLike: [] },
        { id: "t2", term: "GemVoice", enabled: false, source: "hex", createdMs: 2, soundsLike: ["gem boi", "dem voice"] },
      ],
      "GemVoice.vocabularyLimit": 1000,
      "GemVoice.fileExtensions": ["wav", "m4a", "mp3", "flac", "ogg", "mp4", "mov"],
      "GemVoice.addTerm": record("addTerm", "t3"),
      "GemVoice.toggleDictation": record("toggleDictation"),
      "GemVoice.cancelDictation": record("cancelDictation"),
      "GemVoice.copy": record("copy", true),
      "GemVoice.importHex": record("importHex", { added: 3, duplicates: 1, invalid: 0, overLimit: 0, spellingsAdded: 2 }),
      "GemVoice.setTermSoundsLike": record("setTermSoundsLike", ["gem voi"]),
      "GemVoice.microphones": async () => [{ id: "mic-1", name: "Blue Yeti X", isDefault: true }],
      "GemVoice.permissions": async () => ({
        microphone: "granted",
        accessibility: "denied",
        inputMonitoring: "not_determined",
      }),
      "GemVoice.keyInfo": async () => ({ source: "environment", masked: "AIza...wxyz" }),
      "GemVoice.launchAtLogin": async () => false,
      "GemVoice.launchAtLoginBlocked": async () => false,
      "GemVoice.hideHud": false,
      "GemVoice.placeHud": false,
      "GemVoice.hudReady": record("hudReady"),
      "GemVoice.launchedAtLogin": false,
      "GemVoice.setDockIconVisible": record("setDockIconVisible"),
      "GemVoice.captureHotkey": record("captureHotkey"),
      "GemVoice.setHotkeyPreset": record("setHotkeyPreset"),
      "GemVoice.resetHotkey": record("resetHotkey"),
      "GemVoice.setMonitor": record("setMonitor"),
      "GemVoice.pointerLocation": { x: 100, y: 100 },
      "GemVoice.logFolder": "/Users/test/Library/Application Support/com.thuongtin.gemvoice/logs",
      "GemVoice.openLogFolder": record("openLogFolder"),
      // No quit request: the wait ends at once instead of pending when the test stops.
      "GemVoice.nextQuitRequest": async () => false,
      "GemVoicePhones.status": async () => PHONES_OFF,
      "GemVoicePhones.setEnabled": record("phonesSetEnabled", PHONES_OFF),
      "GemVoicePhones.startPairing": record("startPairing"),
      "GemVoicePhones.cancelPairing": record("cancelPairing"),
      "GemVoicePhones.forget": record("forget"),
    },
  };
}

async function launch(calls: Calls, native: Record<string, unknown> = {}, platform: "macos" | "windows" = "macos") {
  const modules = fakes(calls);
  Object.assign(modules["gemvoice-native"], native);
  return open("./App.tsx", { platform, width: 1100, height: 800, modules });
}

describe("GemVoice", () => {
  test("idle replay offers Cancel in Home and the tray without Input Monitoring", async () => {
    const calls: Calls = {};
    const app = await open("./App.replay.fixture.tsx", {
      platform: "macos",
      width: 1100,
      height: 800,
      modules: fakes(calls),
      host: {},
    });
    await app.waitFor("text:Transcribe a file");
    expect(app.texts()).not.toContain("Cancel");
    for (const surface of ["Home", "tray"]) {
      await app.host.send("replay", true);
      await app.waitFor("text:Cancel");
      expect(app.texts()).toContain("Hotkey listener off");
      expect(app.texts()).toContain("Start dictation");
      expect(app.texts()).toContain("Ready");
      if (surface === "Home") await app.press("role:button[Cancel]");
      else await app.host.send("trayCancel");
      const expected = surface === "Home" ? 1 : 2;
      await app.waitUntil(() => calls.cancelDictation?.length === expected);
      await app.host.send("replay", false);
      await app.waitFor("text:Transcribe a file");
      expect(app.texts()).not.toContain("Cancel");
      await app.host.send("trayCancel");
      expect(calls.cancelDictation).toHaveLength(expected);
    }
  });

  async function quitFixture(platform: "macos" | "windows" = "macos") {
    return open("./App.replay.fixture.tsx", {
      platform, width: 1100, height: 800, modules: fakes({}), host: {},
    });
  }

  test("normal quit waits for History before Application.quit", async () => {
    const app = await quitFixture();
    await app.waitFor("text:Transcribe a file");
    await app.host.send("recording", 6);
    await app.waitFor("text:Recording 0:00");
    await app.host.send("trayQuit");
    await app.waitFor("text:Fixture flush started 1");
    expect(app.texts()).not.toContain("Fixture Application.quit called");
    await app.host.send("finishFlush", true);
    await app.waitFor("text:Fixture Application.quit called");
  });

  test("failed History flush leaves the app open and lets the user retry or quit anyway", async () => {
    const app = await quitFixture();
    await app.waitFor("text:Transcribe a file");
    await app.host.send("recording", 6);
    await app.waitFor("text:Recording 0:00");
    await app.host.send("trayQuit");
    await app.waitFor("text:Fixture flush started 1");
    await app.host.send("finishFlush", false);
    await app.waitFor("role:button[Retry and quit]");
    expect(app.texts()).not.toContain("Fixture Application.quit called");
    await app.press("role:button[Retry and quit]");
    await app.waitFor("text:Fixture flush started 2");
    expect(app.texts()).not.toContain("Fixture Application.quit called");
    await app.host.send("finishFlush", false);
    await app.press("role:button[Quit anyway]");
    await app.waitFor("text:Fixture Application.quit called");
  });

  test("Windows History-only says saved only after disk commit and surfaces failure", async () => {
    const app = await quitFixture("windows");
    await app.waitFor("text:Transcribe a file");
    await app.host.send("historyCommit", { accepted: 1, durable: 0, failed: false });
    await app.waitFor("text:Saving to History...");
    expect(app.texts()).not.toContain("Saved to History");
    await app.host.send("historyCommit", { accepted: 1, durable: 0, failed: true });
    await app.waitFor("text:Could not save to History. The transcript is still in memory.");
    expect(app.texts()).not.toContain("Saved to History");
    await app.host.send("historyCommit", { accepted: 1, durable: 1, failed: false });
    await app.waitFor("text:Saved to History");
  });

  test("meter clock updates do not cross into a newer recording revision", async () => {
    const app = await open("./App.replay.fixture.tsx", {
      platform: "macos", width: 1100, height: 800, modules: fakes({}), host: {},
    });
    await app.host.send("recording", 50);
    await app.host.send("sample", { version: 50, elapsedMs: 4_000 });
    await app.waitFor("text:Recording 0:04");
    await app.host.send("recording", 51);
    await app.waitFor("text:Recording 0:00");
    await app.host.send("sample", { version: 50, elapsedMs: 9_000 });
    expect(app.texts()).not.toContain("Recording 0:09");
    await app.host.send("sample", { version: 51, elapsedMs: 5_000 });
    await app.waitFor("text:Recording 0:05");
  });

  test("home shows the dictation controls, missing permissions and recent transcripts", async () => {
    const calls: Calls = {};
    const app = await launch(calls);
    await app.waitFor("text:Not allowed");
    const texts = app.texts();
    expect(texts).not.toContain("Blue Yeti X (default)");
    expect(texts).toContain("Start dictation");
    expect(texts).toContain("Earlier fixture");
    expect(texts).toContain("Accessibility");
    expect(texts).toContain("Not allowed");
    expect(texts).toContain("Granted");
    await app.press("id:dictate");
    await app.waitUntil(() => (calls.toggleDictation ?? []).length === 1);
  });

  test("history lists and copies transcripts", async () => {
    const calls: Calls = {};
    const app = await launch(calls);
    await app.press("id:nav-history");
    await app.waitFor("text:Deploy the Kubernetes cluster tomorrow");
    expect(app.texts()).toContain("Dictation");
    expect(app.texts()).toContain("Live");
    expect(calls.copy ?? []).toEqual([]);
    await app.press("role:button[Copy]");
    await app.waitUntil(() => (calls.copy ?? []).length === 1);
    expect(calls.copy[0]).toEqual(["Deploy the Kubernetes cluster tomorrow"]);
  });

  test("history initially renders one page and expands on demand", async () => {
    const rows = Array.from({ length: 63 }, (_, index) => ({
      ...ENTRY, id: `fixture-${index}`, transcript: `History pagination row ${index + 1}`,
    }));
    const app = await launch({}, { "GemVoice.historyPage": rows });
    await app.press("id:nav-history");
    await app.waitFor("text:History pagination row 50");
    expect(app.texts()).not.toContain("History pagination row 51");
    await app.press("role:button[Load more]");
    await app.waitFor("text:History pagination row 63");
  });

  test("accepted History clear removes Keep and retries only the original revision", async () => {
    const app = await quitFixture();
    await app.host.send("seedDeletion", false);
    await app.press("id:nav-history");
    await app.waitFor("text:Deploy the Kubernetes cluster tomorrow");
    await app.press("role:button[Clear all]");
    await app.waitFor("role:button[Keep]");
    await app.press("role:button[Delete all]");
    await app.waitFor("text:Saving History deletion...");
    expect(app.texts()).not.toContain("Keep");
    expect(app.texts()).not.toContain("History cleared");
    await app.host.send("finishDeletion", false);
    await app.waitFor("role:button[Retry save]");
    expect(app.texts()).not.toContain("Keep");
    expect(app.texts()).not.toContain("History cleared");

    await app.press("id:nav-home");
    await app.press("id:nav-history");
    await app.press("role:button[Retry save]");
    await app.waitFor("text:Saving History deletion...");
    await app.host.send("finishDeletion", true);
    await app.waitFor("text:History cleared");
    expect(app.texts()).not.toContain("Retry save");
    expect(app.texts()).not.toContain("Deploy the Kubernetes cluster tomorrow");
  });

  test("History clear refused before acceptance still offers Keep", async () => {
    const app = await quitFixture();
    await app.host.send("seedDeletion", true);
    await app.press("id:nav-history");
    await app.press("role:button[Clear all]");
    await app.press("role:button[Delete all]");
    await app.waitFor("text:Fixture refused deletion before acceptance");
    await app.waitFor("role:button[Keep]");
    expect(app.texts()).not.toContain("Retry save");
    await app.press("role:button[Keep]");
    await app.waitFor("text:Deploy the Kubernetes cluster tomorrow");
  });

  test("accepted History entry deletion also retries only the original revision", async () => {
    const app = await quitFixture();
    await app.host.send("seedDeletion", false);
    await app.press("id:nav-history");
    await app.press("role:button[Delete]");
    await app.waitFor("text:Saving History deletion...");
    await app.host.send("finishDeletion", false);
    await app.press("role:button[Retry save]");
    await app.waitFor("text:Saving History deletion...");
    await app.host.send("finishDeletion", true);
    await app.waitFor("text:Transcript deleted");
    expect(app.texts()).not.toContain("Deploy the Kubernetes cluster tomorrow");
  });

  test("Windows History lists transcripts and copies only on request", async () => {
    const calls: Calls = {};
    const app = await launch(calls, {}, "windows");
    await app.press("id:nav-history");
    await app.waitFor("text:Deploy the Kubernetes cluster tomorrow");
    expect(app.texts()).toContain("Dictation");
    expect(calls.copy ?? []).toEqual([]);
    await app.press("role:button[Copy]");
    await app.waitUntil(() => (calls.copy ?? []).length === 1);
    expect(calls.copy[0]).toEqual(["Deploy the Kubernetes cluster tomorrow"]);
  });

  test("edit suggestions have a badge, explicit actions and keep typing focus", async () => {
    const calls: Calls = {};
    const app = await launch(calls, {
      "GemVoice.suggestions": [{ from: "or ka", to: "Orca" }, { from: "nash", to: "nsh" }],
    });
    await app.waitFor("id:suggestion-count");
    expect(app.texts()).toContain("2");
    await app.press("id:nav-vocabulary");
    await app.waitFor("text:or ka → Orca");
    expect(app.texts()).toContain("From your edits. Add saves the term and its sounds-like spelling.");
    await app.press("id:dismiss-1");
    await app.press("id:accept-0");
    await app.waitUntil(() => calls.resolveSuggestion?.length === 2);
    expect(calls.resolveSuggestion).toEqual([["nsh", false], ["Orca", true]]);
    await app.keyboard.press("x");
    expect(app.value("id:vocab-new")).toBe("x");
  });

  test("context settings toggle independently and support category, recent app and removal", async () => {
    const calls: Calls = {};
    const app = await launch(calls);
    await app.press("id:nav-settings");
    await app.waitFor("text:Use surrounding text context");
    await app.press("role:switch[Use surrounding text context]");
    await app.press("role:switch[Learn vocabulary from edits]");
    await app.press("role:button[Use recent app]");
    expect(app.value("id:rule-target")).toBe("code.exe");
    await app.press("role:button[Code]");
    expect(app.value("id:rule-target")).toBe("category:code");
    await app.press("role:button[Save rule]");
    await app.waitUntil(() => calls.savePrefs?.length === 3);
    expect(calls.savePrefs[0]).toEqual([{ ...PREFS, fieldContextEnabled: false }]);
    expect(calls.savePrefs[1]).toEqual([{ ...PREFS, autoLearnVocabulary: false }]);
    expect(calls.savePrefs[2]).toEqual([{ ...PREFS, smartRules: [{ target: "category:code", enabled: true }] }]);
    const second = await launch(calls, {
      "GemVoice.prefs": { ...PREFS, smartRules: [{ target: "category:code", enabled: true }] },
    });
    await second.press("id:nav-settings");
    await second.press("role:button[Remove rule]");
    await second.waitUntil(() => calls.savePrefs?.length === 4);
    expect(calls.savePrefs[3]).toEqual([PREFS]);
  });

  test("vocabulary counts, adds and imports terms", async () => {
    const calls: Calls = {};
    const app = await launch(calls);
    await app.press("id:nav-vocabulary");
    await app.waitFor("text:Kubernetes");
    expect(app.texts()).not.toContain("From your edits. Add saves the term and its sounds-like spelling.");
    expect(app.texts()).toContain("0/1000");
    expect(app.texts()).toContain("Hex");
    await app.type("id:vocab-new", "Gemini Live");
    await app.press("role:button[Add]");
    await app.waitUntil(() => (calls.addTerm ?? []).length === 1);
    expect(calls.addTerm[0]).toEqual(["Gemini Live"]);
    await app.press("role:button[Import from Hex]");
    await app.waitFor("text:Imported 3 terms from Hex (1 already here, 2 new sounds-like spellings)");
    expect(app.texts()).toContain("Sounds like: gem boi, dem voice");
  });

  test("vocabulary keeps the new-term field focused after Return and after Add", async () => {
    const calls: Calls = {};
    const app = await launch(calls);
    await app.press("id:nav-vocabulary");
    await app.waitFor("text:Kubernetes");
    await app.type("id:vocab-new", "Gemini");
    await app.submit("id:vocab-new");
    await app.waitUntil(() => (calls.addTerm ?? []).length === 1);
    expect(app.value("id:vocab-new")).toBe("");
    // No click: the keys go on into the field, and Return adds the next term.
    for (const key of ["l", "i", "v", "e"]) await app.keyboard.press(key);
    expect(app.value("id:vocab-new")).toBe("live");
    await app.keyboard.press("enter");
    await app.waitUntil(() => (calls.addTerm ?? []).length === 2);
    expect(calls.addTerm).toEqual([["Gemini"], ["live"]]);
    // Add, a click away from the field, hands the focus back to it too.
    await app.type("id:vocab-new", "Orca");
    await app.press("role:button[Add]");
    await app.waitUntil(() => (calls.addTerm ?? []).length === 3);
    for (const key of ["n", "s", "h"]) await app.keyboard.press(key);
    expect(app.value("id:vocab-new")).toBe("nsh");
  });

  test("vocabulary edits sounds-like spellings", async () => {
    const calls: Calls = {};
    const app = await launch(calls);
    await app.press("id:nav-vocabulary");
    await app.waitFor("text:Sounds like: gem boi, dem voice");
    await app.press("id:vocab-edit-t2");
    await app.waitFor("id:vocab-sounds-like");
    await app.type("id:vocab-sounds-like", ",  , gem   voi");
    await app.press("role:button[Save]");
    await app.waitUntil(() => (calls.setTermSoundsLike ?? []).length === 1);
    expect(calls.setTermSoundsLike[0]).toEqual(["t2", ["gem boi", "dem voice", "gem voi"]]);
  });

  test("vocabulary saves a renamed term and its spellings with one press", async () => {
    const calls: Calls = {};
    const app = await launch(calls, {
      // Native `Result<(), _>` calls give `undefined` when they work.
      "GemVoice.renameTerm": (...args: unknown[]) => {
        (calls.renameTerm ??= []).push(args);
      },
    });
    await app.press("id:nav-vocabulary");
    await app.press("id:vocab-edit-t2");
    await app.waitFor("id:vocab-name");
    await app.type("id:vocab-name", " App");
    await app.type("id:vocab-sounds-like", ", gem voi");
    await app.press("role:button[Save]");
    await app.waitUntil(() => (calls.setTermSoundsLike ?? []).length === 1);
    expect(calls.renameTerm).toEqual([["t2", "GemVoice App"]]);
    expect(calls.setTermSoundsLike[0]).toEqual(["t2", ["gem boi", "dem voice", "gem voi"]]);
    await app.waitFor("id:vocab-edit-t2");
  });

  test("TinyASR is opt-in, and an old Live preference survives the switch", async () => {
    const calls: Calls = {};
    const app = await launch(calls);
    await app.press("id:nav-settings");
    await app.press("role:button[TinyASR (on device)]");
    await app.waitUntil(() => calls.savePrefs?.length === 1);
    expect(calls.savePrefs[0]).toEqual([{ ...PREFS, tinyAsr: true }]);
  });

  test("TinyASR refreshes a filtered download, selects an installed language and never asks for a key", async () => {
    const calls: Calls = {};
    const start = { active: "vi", done: 25, total: 100, disk: 0, installed: [], incomplete: [], error: null, recovery: false };
    let finished = false;
    const app = await launch(calls, {
      "GemVoice.prefs": { ...PREFS, tinyAsr: true },
      "GemVoice.keyInfo": record(calls, "key"),
      "GemVoiceTiny.catalog": [
        { id: "vi", bytes: 36794068, languages: [{ code: "vi", name: "Vietnamese", nativeName: "Tiếng Việt" }] },
        { id: "en-ru-uk", bytes: 33400935, languages: [{ code: "en", name: "English", nativeName: "English" }] },
      ],
      "GemVoiceTiny.status": async () => finished ? { ...start, active: null, done: 100, installed: ["vi"], disk: 43323751 } : start,
      "GemVoiceTiny.cancel": record(calls, "cancel"),
      "GemVoiceTiny.remove": record(calls, "remove"),
    });
    await app.press("id:nav-settings");
    await app.waitFor("text:vi · 25%");
    expect(app.texts().some((text) => text.includes("Auto-detect listens first"))).toBe(true);
    await app.type("id:tiny-search", "Việt");
    expect(app.texts().includes("English")).toBe(false);
    await app.press("role:button[Cancel download]");
    await app.waitUntil(() => calls.cancel?.length === 1);
    finished = true;
    await app.waitFor("text:Installed");
    await app.press("role:button[Vietnamese]");
    await app.waitUntil(() => calls.savePrefs?.length === 1);
    expect(calls.savePrefs[0]).toEqual([{ ...PREFS, tinyAsr: true, tinyLanguage: "vi" }]);
    await app.press("id:tiny-remove-vi");
    await app.waitUntil(() => calls.remove?.length === 1);
    expect(calls.remove[0]).toEqual(["vi"]);
    expect(calls.key ?? []).toEqual([]);
  });

  test("settings shows the masked key and saves prefs", async () => {
    const calls: Calls = {};
    const app = await launch(calls);
    await app.press("id:nav-settings");
    await app.waitFor("text:AIza...wxyz");
    expect(app.texts()).toContain("GEMINI_API_KEY");
    expect(app.texts()).toContain("Test Connection");
    await app.press("role:button[Copy only]");
    await app.waitUntil(() => (calls.savePrefs ?? []).length === 1);
    expect(calls.savePrefs[0]).toEqual([{ ...PREFS, pasteMethod: "copy_only" }]);
  });

  test("macOS places both Option presets side by side and updates the Settings and Home badges", async () => {
    const calls: Calls = {};
    const app = await open("./App.replay.fixture.tsx", {
      platform: "macos",
      width: 780,
      height: 800,
      modules: fakes(calls),
      host: {},
    });
    await app.press("id:nav-settings");
    const any = "role:button[Use Option]";
    const right = "role:button[Use Right Option]";
    await app.waitFor(right);
    const leftButton = app.layout(any);
    const rightButton = app.layout(right);
    if (!leftButton || !rightButton) throw new Error("Missing Option preset buttons");
    expect(leftButton.y).toBe(rightButton.y);
    expect(leftButton.x + leftButton.width).toBeLessThan(rightButton.x);
    expect(rightButton.clipped).toBe(false);

    await app.press(right);
    await app.waitFor("text:Right Option");
    await app.waitUntil(() => calls.setHotkeyPreset?.length === 1);
    expect(calls.setHotkeyPreset).toEqual([["right_option"]]);
    await app.press("id:nav-home");
    await app.waitFor("text:Right Option");

    await app.press("id:nav-settings");
    await app.press(any);
    await app.waitFor("text:Option");
    await app.waitUntil(() => calls.resetHotkey?.length === 1);
    expect(app.texts()).not.toContain("Right Option");
    expect(calls.savePrefs ?? []).toEqual([]);
  });

  test("selecting either macOS Option preset exits shortcut capture", async () => {
    const calls: Calls = {};
    const app = await open("./App.replay.fixture.tsx", {
      platform: "macos",
      width: 780,
      height: 800,
      modules: fakes(calls),
      host: {},
    });
    await app.press("id:nav-settings");
    for (const label of ["Right Option", "Right Option", "Option"]) {
      await app.press("role:button[Change shortcut]");
      await app.waitFor("text:Press keys...");
      await app.press(`role:button[Use ${label}]`);
      await app.waitFor("role:button[Change shortcut]");
      await app.waitFor(`text:${label}`);
      expect(app.texts()).not.toContain("Press keys...");
    }
    await app.waitUntil(() => calls.resetHotkey?.length === 1);
    expect(calls.captureHotkey).toEqual([[true], [true], [true]]);
    expect(calls.setHotkeyPreset).toEqual([["right_option"], ["right_option"]]);
  });

  test("settings switches dictation between Live and Batch", async () => {
    const calls: Calls = {};
    const app = await launch(calls);
    await app.press("id:nav-settings");
    await app.waitFor("text:Dictation mode");
    expect(app.texts()).toContain("Live (real-time HUD)");
    await app.press("role:button[Batch (compact waveform)]");
    await app.waitUntil(() => (calls.savePrefs ?? []).length === 1);
    expect(calls.savePrefs[0]).toEqual([{ ...PREFS, dictationMode: "batch" }]);
  });

  test("settings moves the recording pill like Hex", async () => {
    const calls: Calls = {};
    const app = await launch(calls);
    await app.press("id:nav-settings");
    await app.waitFor("text:Recording pill");
    await app.press("role:button[Top]");
    await app.waitUntil(() => (calls.savePrefs ?? []).length === 1);
    expect(calls.savePrefs[0]).toEqual([{ ...PREFS, hudPosition: "top" }]);
    await app.press("role:button[Pointer]");
    await app.waitUntil(() => (calls.savePrefs ?? []).length === 2);
    expect(calls.savePrefs[1]).toEqual([{ ...PREFS, hudPosition: "pointer" }]);
  });

  test("settings mutes other audio with zero volume", async () => {
    const calls: Calls = {};
    const app = await launch(calls);
    await app.press("id:nav-settings");
    await app.waitFor("text:Lower other audio while recording");
    await app.press("role:button[Mute]");
    await app.waitUntil(() => (calls.savePrefs ?? []).length === 1);
    expect(calls.savePrefs[0]).toEqual([{ ...PREFS, duckPercent: 0 }]);
  });

  test("settings shows the diagnostics folder and opens it", async () => {
    const calls: Calls = {};
    const app = await launch(calls);
    await app.press("id:nav-settings");
    await app.waitFor("text:Write debug logs");
    expect(app.texts()).toContain("/Users/test/Library/Application Support/com.thuongtin.gemvoice/logs");
    await app.press("role:button[Open Log Folder]");
    await app.waitUntil(() => (calls.openLogFolder ?? []).length === 1);
  });

  test("Command-Q leaves GemVoice in the menu bar and reopening brings the window back", async () => {
    const calls: Calls = {};
    const app = await launch(calls);
    await app.waitFor("text:Start dictation");
    await app.quitRequest();
    expect(app.quit()).toBe(false);
    expect(app.windowIds()).not.toContain("main");
    expect(calls.setDockIconVisible?.at(-1)).toEqual([false]);
    // A microphone test or shortcut capture must not outlive the window.
    expect(calls.setMonitor?.at(-1)).toEqual([false]);
    expect(calls.captureHotkey?.at(-1)).toEqual([false]);
    await app.reopen();
    expect(app.windowIds()).toContain("main");
    expect(calls.setDockIconVisible?.at(-1)).toEqual([true]);
  });

  test("a login launch starts in the menu bar without a window", async () => {
    const calls: Calls = {};
    const app = await launch(calls, { "GemVoice.launchedAtLogin": true });
    await app.waitUntil(() => (calls.setDockIconVisible ?? []).length > 0);
    expect(app.windowIds()).not.toContain("main");
    expect(calls.setDockIconVisible?.at(-1)).toEqual([false]);
  });

  test("on Windows a second launch shows the window of a login start", async () => {
    const calls: Calls = {};
    let asks = 0;
    const app = await launch(
      calls,
      {
        "GemVoice.launchedAtLogin": true,
        // One later launch, then none: the next wait never ends.
        "GemVoice.nextShowRequest": () => (asks++ === 0 ? Promise.resolve(true) : new Promise(() => undefined)),
      },
      "windows",
    );
    await app.waitUntil(() => app.windowIds().includes("main"));
    expect(asks).toBe(2);
    expect(calls.setDockIconVisible?.at(-1)).toEqual([true]);
  });

  test("Windows Settings explains direct insertion and says when Startup apps blocks GemVoice", async () => {
    const calls: Calls = {};
    const app = await launch(
      calls,
      {
        "GemVoice.prefs": { ...PREFS, clipboardInsert: true },
        "GemVoice.launchAtLoginBlocked": async () => true,
        "GemVoice.openPermission": record(calls, "openPermission"),
      },
      "windows",
    );
    await app.press("id:nav-settings");
    await app.waitFor("text:History only");
    expect(app.texts()).toContain("Use Ctrl+Win");
    expect(app.texts()).not.toContain("Use Right Option");
    expect(app.texts()).not.toContain("Use the clipboard for apps that need it");
    expect(app.texts()).not.toContain("Restore the clipboard after pasting");
    expect(app.texts().some((text) => text.includes("Automatic insertion never uses the clipboard."))).toBe(true);
    await app.waitFor("text:Turned off in Windows Startup apps, so Windows skips GemVoice at login. Turn it on there.");
    await app.press("role:button[Open Startup apps]");
    await app.waitUntil(() => (calls.openPermission ?? []).length === 1);
    expect(calls.openPermission[0]).toEqual(["startup_apps"]);
  });

  test("on Windows a blocked microphone says which switches to turn on", async () => {
    const app = await launch(
      {},
      {
        "GemVoice.permissions": async () => ({
          microphone: "denied",
          accessibility: "granted",
          inputMonitoring: "granted",
        }),
      },
      "windows",
    );
    await app.waitFor("text:Not allowed");
    expect(app.texts().some((t) => t.startsWith("Microphone access is off in Windows Settings"))).toBe(true);
  });

  test("the sidebar status lines stay inside their card", async () => {
    const app = await launch(
      {},
      { "GemVoice.keyInfo": async () => ({ source: "keychain", masked: "AIza...wxyz" }) },
      "windows",
    );
    await app.waitFor("text:Gemini key in Credential Manager");
    const card = app.layout("id:status-card");
    const line = app.layout("text:Gemini key in Credential Manager");
    expect(card).not.toBeNull();
    expect(line).not.toBeNull();
    if (!card || !line) return;
    // 14 pt padding and a hairline border inside the card.
    expect(line.x + line.width).toBeLessThanOrEqual(card.x + card.width - 14);
    expect(line.y + line.height).toBeLessThanOrEqual(card.y + card.height - 14);
    expect(line.clipped).toBe(false);
  });

  test("transcribe file offers both modes", async () => {
    const app = await launch({});
    await app.press("id:nav-file");
    await app.waitFor("text:Timestamps & Diarization");
    expect(app.texts()).toContain("No file chosen");
    expect(app.enabled("role:button[Transcribe]")).toBe(false);
  });
  test("Settings pairs a phone with a QR code and forgets a paired one", async () => {
    const calls: Calls = {};
    const pairing = { code: "ABCDE-FGHJK", expiresMs: Date.now() + 299_000, link: "gemvoice://pair?v=1", qrSize: 2, qr: "1001" };
    const phone = { id: "p1", name: "Pixel 10 Pro XL", pairedMs: 1, seenMs: 0, connected: true };
    let paired = false;
    const app = await launch(calls, {
      "GemVoicePhones.status": async () => ({
        ...PHONES_OFF,
        enabled: true,
        addresses: ["100.68.0.1:47832"],
        phones: [phone],
        pairing: paired ? pairing : null,
      }),
      "GemVoicePhones.startPairing": async () => {
        paired = true;
        (calls.startPairing ??= []).push([]);
        return pairing;
      },
    });
    await app.press("id:nav-settings");
    await app.waitFor("text:Pixel 10 Pro XL");
    expect(app.texts()).toContain("Connected");
    expect(app.texts()).toContain("Listening on 100.68.0.1:47832");
    await app.press("id:pair-phone");
    await app.waitFor("text:ABCDE-FGHJK");
    expect(app.accessibility("id:pairing-qr")?.label).toBe("Pairing QR code");
    expect(app.texts().some((text) => text.startsWith("Expires in 4:"))).toBe(true);
    await app.press("role:button[Forget]");
    await app.waitUntil(() => (calls.forget ?? []).length === 1);
    expect(calls.forget[0]).toEqual(["p1"]);
  });
});
