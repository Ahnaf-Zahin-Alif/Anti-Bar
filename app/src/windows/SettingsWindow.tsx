import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ChevronDown, Layers, LayoutGrid, Palette, Sliders, Sparkles } from "lucide-react";
import { AppConfig, IcsEvent, MonitorInfo } from "../types";
import { STRINGS } from "../i18n";
import { isValidHttpsUrl } from "../utils";

type Tab = "appearance" | "dock" | "notch" | "widgets" | "behavior";
type SaveState =
  | { kind: "idle" }
  | { kind: "debouncing"; timer: number; next: AppConfig };
type SelectOption = { value: string; label: string };

function PillSelect({
  label,
  value,
  options,
  onChange,
}: {
  label: string;
  value: string;
  options: SelectOption[];
  onChange: (value: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const wrapRef = useRef<HTMLDivElement>(null);
  const current = options.find((o) => o.value === value)?.label ?? value;

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (e: PointerEvent) => {
      if (!wrapRef.current?.contains(e.target as Node)) setOpen(false);
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  return (
    <div className="pill-select-wrap" ref={wrapRef}>
      <button
        type="button"
        className="pill-select pill-select-trigger"
        aria-label={`${label}: ${current}`}
        aria-haspopup="listbox"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
      >
        <span>{current}</span>
        <ChevronDown size={14} className={open ? "pill-chevron open" : "pill-chevron"} />
      </button>
      {open && (
        <div className="pill-menu" role="listbox" aria-label={label}>
          {options.map((opt) => (
            <button
              key={opt.value}
              type="button"
              role="option"
              aria-selected={opt.value === value}
              className={`pill-option ${opt.value === value ? "selected" : ""}`}
              onClick={() => {
                setOpen(false);
                if (opt.value !== value) onChange(opt.value);
              }}
            >
              {opt.label}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

export function SettingsWindow() {
  const [config, setConfig] = useState<AppConfig | null>(null);
  const [tab, setTab] = useState<Tab>("appearance");
  const [feedStatus, setFeedStatus] = useState<string>("");
  const [monitors, setMonitors] = useState<MonitorInfo[]>([]);
  const [coordDraft, setCoordDraft] = useState<{ lat: string; lon: string } | null>(null);
  const [newPinName, setNewPinName] = useState("");
  const [newPinPath, setNewPinPath] = useState("");
  const saveState = useRef<SaveState>({ kind: "idle" });

  useEffect(() => {
    invoke<AppConfig>("get_config").then(setConfig).catch(() => {});
    invoke<MonitorInfo[]>("get_monitors").then(setMonitors).catch(() => {});
    const unlistenCfg = listen<AppConfig>("antibar://config-changed", (e) => setConfig(e.payload));
    const flushPending = () => {
      if (saveState.current.kind === "debouncing") {
        window.clearTimeout(saveState.current.timer);
        const pending = saveState.current.next;
        saveState.current = { kind: "idle" };
        invoke("update_config", { newConfig: pending }).catch(() => {});
      }
    };
    window.addEventListener("pagehide", flushPending);
    return () => {
      window.removeEventListener("pagehide", flushPending);
      flushPending();
      unlistenCfg.then((u) => u());
    };
  }, []);

  const patch = (partial: Partial<AppConfig>, immediate = true) => {
    if (!config) return;
    const next = { ...config, ...partial };
    setConfig(next);
    if (saveState.current.kind === "debouncing") {
      window.clearTimeout(saveState.current.timer);
      saveState.current = { kind: "idle" };
    }
    if (immediate) {
      invoke("update_config", { newConfig: next }).catch(console.error);
      return;
    }
    const timer = window.setTimeout(() => {
      if (saveState.current.kind === "debouncing") {
        const target = saveState.current.next;
        saveState.current = { kind: "idle" };
        invoke("update_config", { newConfig: target }).catch(console.error);
      }
    }, 70);
    saveState.current = { kind: "debouncing", timer, next };
  };

  if (!config) return null;

  return (
    <div className={`settings-shell theme-${config.theme}`}>
      <aside className="settings-sidebar">
        <div style={{ fontSize: 16, fontWeight: 700, padding: "0 12px 14px" }}>Anti-Bar</div>
        <button className={`settings-nav-btn ${tab === "appearance" ? "active" : ""}`} onClick={() => setTab("appearance")}>
          <Palette size={16} /> {STRINGS.tabAppearance}
        </button>
        <button className={`settings-nav-btn ${tab === "dock" ? "active" : ""}`} onClick={() => setTab("dock")}>
          <Layers size={16} /> {STRINGS.tabDock}
        </button>
        <button className={`settings-nav-btn ${tab === "notch" ? "active" : ""}`} onClick={() => setTab("notch")}>
          <Sparkles size={16} /> {STRINGS.tabNotch}
        </button>
        <button className={`settings-nav-btn ${tab === "widgets" ? "active" : ""}`} onClick={() => setTab("widgets")}>
          <LayoutGrid size={16} /> {STRINGS.tabWidgets}
        </button>
        <button className={`settings-nav-btn ${tab === "behavior" ? "active" : ""}`} onClick={() => setTab("behavior")}>
          <Sliders size={16} /> {STRINGS.tabBehavior}
        </button>
      </aside>

      <main className="settings-main">
        <h2 style={{ marginTop: 0 }}>{STRINGS.settingsTitle}</h2>

        {tab === "appearance" && (
          <div className="setting-group">
            <div className="setting-row">
              <span>{STRINGS.themeLabel}</span>
              <PillSelect
                label={STRINGS.themeLabel}
                value={config.theme}
                options={[
                  { value: "dark", label: "Dark" },
                  { value: "light", label: "Light" },
                ]}
                onChange={(v) => patch({ theme: v })}
              />
            </div>
            <div className="setting-row">
              <span>{STRINGS.materialLabel}</span>
              <PillSelect
                label={STRINGS.materialLabel}
                value={config.glassMaterial}
                options={[
                  { value: "frosted", label: "Frosted" },
                  { value: "liquid", label: "Liquid" },
                  { value: "matte", label: "Matte" },
                  { value: "classic", label: "Classic" },
                ]}
                onChange={(v) => patch({ glassMaterial: v })}
              />
            </div>
            <div className="setting-row">
              <span>{STRINGS.iconStyle}</span>
              <PillSelect
                label={STRINGS.iconStyle}
                value={config.iconStyle}
                options={[
                  { value: "squircle", label: "Squircle" },
                  { value: "windows", label: "Windows" },
                  { value: "normalized", label: "Normalized" },
                ]}
                onChange={(v) => patch({ iconStyle: v })}
              />
            </div>
          </div>
        )}

        {tab === "dock" && (
          <div className="setting-group">
            <div className="setting-row">
              <span>{STRINGS.iconSize}: {config.iconSize}px</span>
              <input type="range" min={36} max={64} value={config.iconSize} onChange={(e) => patch({ iconSize: Number(e.target.value) }, false)} />
            </div>
            <div className="setting-row">
              <span>{STRINGS.magnification}: {config.magnification.toFixed(2)}x</span>
              <input type="range" min={1.0} max={1.65} step={0.05} value={config.magnification} onChange={(e) => patch({ magnification: Number(e.target.value) }, false)} />
            </div>
            <div className="setting-row">
              <span>{STRINGS.hideInFullscreen}</span>
              <input type="checkbox" aria-label={STRINGS.hideInFullscreen} checked={config.hideInFullscreen} onChange={(e) => patch({ hideInFullscreen: e.target.checked })} />
            </div>
            <div className="setting-row">
              <span>Auto-Hide Dock (Reveal on Bottom Edge)</span>
              <input type="checkbox" aria-label="Auto-Hide Dock" checked={config.autoHideDock} onChange={(e) => patch({ autoHideDock: e.target.checked })} />
            </div>
            <div className="setting-row">
              <span>Display Monitor</span>
              <PillSelect
                label="Display Monitor"
                value={config.monitorMode === "custom" ? `custom:${config.monitorName}` : config.monitorMode}
                options={[
                  { value: "primary", label: "Primary Display" },
                  { value: "cursor", label: "Follow Cursor" },
                  ...monitors.map((m) => ({
                    value: `custom:${m.name}`,
                    label: `${m.name} (${m.width}x${m.height})${m.isPrimary ? " · Primary" : ""}`,
                  })),
                ]}
                onChange={(val) => {
                  if (val.startsWith("custom:")) {
                    patch({ monitorMode: "custom", monitorName: val.slice(7) });
                  } else {
                    patch({ monitorMode: val, monitorName: "" });
                  }
                }}
              />
            </div>
            <div className="setting-row">
              <span>Show Clock &amp; Notifications Pill on Dock</span>
              <input type="checkbox" aria-label="Show Clock Pill on Dock" checked={config.showDockClock} onChange={(e) => patch({ showDockClock: e.target.checked })} />
            </div>
            <div className="setting-row">
              <span>Show Divider Between Pinned &amp; Running Apps</span>
              <input type="checkbox" aria-label="Show Dock Divider" checked={config.showDockSeparator} onChange={(e) => patch({ showDockSeparator: e.target.checked })} />
            </div>
            <div className="setting-row">
              <span>Show Downloads &amp; Trash Tiles on Dock</span>
              <input type="checkbox" aria-label="Show Downloads and Trash on Dock" checked={config.showDockUtilities} onChange={(e) => patch({ showDockUtilities: e.target.checked })} />
            </div>
            <div style={{ marginTop: 14, paddingTop: 12, borderTop: "1px solid var(--border)" }}>
              <div style={{ fontWeight: 600, marginBottom: 8 }}>Custom Pinned Apps</div>
              <div style={{ display: "flex", gap: 6, marginBottom: 8 }}>
                <input
                  type="text"
                  className="pill-select"
                  placeholder="App name"
                  aria-label="Pinned App Name"
                  value={newPinName}
                  onChange={(e) => setNewPinName(e.target.value)}
                  style={{ width: 130 }}
                />
                <input
                  type="text"
                  className="pill-select"
                  placeholder="C:\\Path\\to\\app.exe"
                  aria-label="Pinned App Path"
                  value={newPinPath}
                  onChange={(e) => setNewPinPath(e.target.value)}
                  style={{ flex: 1 }}
                />
                <button
                  type="button"
                  className="icon-btn"
                  onClick={() => {
                    const name = newPinName.trim();
                    const path = newPinPath.trim();
                    if (!name || !path) return;
                    patch({
                      pinnedApps: [
                        ...config.pinnedApps,
                        { id: `custom:${Date.now()}`, name, path },
                      ],
                    });
                    setNewPinName("");
                    setNewPinPath("");
                  }}
                >
                  Add
                </button>
              </div>
              {config.pinnedApps.length === 0 ? (
                <div className="muted-label" style={{ fontSize: 12 }}>
                  Using Windows Taskbar pins automatically. Add custom shortcuts above to pin ahead of them.
                </div>
              ) : (
                config.pinnedApps.map((app, idx) => (
                  <div key={app.id} className="setting-row" style={{ padding: "6px 0" }}>
                    <span style={{ fontSize: 13 }}>{app.name}</span>
                    <div style={{ display: "flex", gap: 4 }}>
                      <button
                        type="button"
                        className="icon-btn"
                        aria-label={`Move ${app.name} up`}
                        disabled={idx === 0}
                        onClick={() => {
                          const next = [...config.pinnedApps];
                          [next[idx - 1], next[idx]] = [next[idx], next[idx - 1]];
                          patch({ pinnedApps: next });
                        }}
                      >
                        ↑
                      </button>
                      <button
                        type="button"
                        className="icon-btn"
                        aria-label={`Move ${app.name} down`}
                        disabled={idx === config.pinnedApps.length - 1}
                        onClick={() => {
                          const next = [...config.pinnedApps];
                          [next[idx + 1], next[idx]] = [next[idx], next[idx + 1]];
                          patch({ pinnedApps: next });
                        }}
                      >
                        ↓
                      </button>
                      <button
                        type="button"
                        className="icon-btn"
                        aria-label={`Remove ${app.name}`}
                        onClick={() =>
                          patch({
                            pinnedApps: config.pinnedApps.filter((_, j) => j !== idx),
                          })
                        }
                      >
                        ×
                      </button>
                    </div>
                  </div>
                ))
              )}
            </div>
          </div>
        )}

        {tab === "notch" && (
          <div className="setting-group">
            <div className="setting-row">
              <span>{STRINGS.notchEnabled}</span>
              <input type="checkbox" aria-label={STRINGS.notchEnabled} checked={config.notchEnabled} onChange={(e) => patch({ notchEnabled: e.target.checked })} />
            </div>
            <div className="setting-row">
              <span>Top Bar Style</span>
              <PillSelect
                label="Top Bar Style"
                value={config.notchStyle || "notch"}
                options={[
                  { value: "notch", label: "Notch (Top Edge)" },
                  { value: "island", label: "Dynamic Island (Floating)" },
                ]}
                onChange={(v) => patch({ notchStyle: v })}
              />
            </div>
            <div className="setting-row">
              <span>Expand Trigger</span>
              <PillSelect
                label="Expand Trigger"
                value={config.notchExpandMode || "click"}
                options={[
                  { value: "click", label: "Click to expand" },
                  { value: "hover", label: "Hover to expand" },
                ]}
                onChange={(v) => patch({ notchExpandMode: v })}
              />
            </div>
            <div className="setting-row">
              <span>12-Hour Clock (AM/PM)</span>
              <input type="checkbox" aria-label="12-Hour Clock" checked={config.use12HourClock} onChange={(e) => patch({ use12HourClock: e.target.checked })} />
            </div>
            <div className="setting-row">
              <span>{STRINGS.showLyrics}</span>
              <input type="checkbox" aria-label={STRINGS.showLyrics} checked={config.showLyrics} onChange={(e) => patch({ showLyrics: e.target.checked })} />
            </div>
            <div className="setting-row">
              <span>Clipboard History in Shelf</span>
              <input type="checkbox" aria-label="Clipboard History in Shelf" checked={config.notchClipboardCapture} onChange={(e) => patch({ notchClipboardCapture: e.target.checked })} />
            </div>
            <div className="setting-row">
              <span>Prayer Times Tab</span>
              <input type="checkbox" aria-label="Prayer Times Tab" checked={config.prayerEnabled} onChange={(e) => patch({ prayerEnabled: e.target.checked })} />
            </div>
            {config.prayerEnabled && (
              <>
                <div className="setting-row">
                  <span>Prayer Location</span>
                  <PillSelect
                    label="Prayer Location"
                    value={config.prayerCity || "Dhaka"}
                    options={[
                      { value: "Dhaka", label: "Dhaka" },
                      { value: "Makkah", label: "Makkah" },
                      { value: "Madinah", label: "Madinah" },
                      { value: "Istanbul", label: "Istanbul" },
                      { value: "London", label: "London" },
                      { value: "New York", label: "New York" },
                      { value: "Dubai", label: "Dubai" },
                      { value: "Cairo", label: "Cairo" },
                      { value: "Kuala Lumpur", label: "Kuala Lumpur" },
                      { value: "Custom", label: "Custom Coordinates" },
                    ]}
                    onChange={(city) => {
                      const presets: Record<string, [number, number, string]> = {
                        Dhaka: [23.8103, 90.4125, "Karachi"],
                        Makkah: [21.4225, 39.8262, "UmmAlQura"],
                        Madinah: [24.4672, 39.6112, "UmmAlQura"],
                        Istanbul: [41.0082, 28.9784, "MWL"],
                        London: [51.5072, -0.1276, "MWL"],
                        "New York": [40.7128, -74.006, "ISNA"],
                        Dubai: [25.2048, 55.2708, "UmmAlQura"],
                        Cairo: [30.0444, 31.2357, "Egyptian"],
                        "Kuala Lumpur": [3.139, 101.6869, "MWL"],
                      };
                      const p = presets[city];
                      setCoordDraft(null);
                      if (p) {
                        patch({ prayerCity: city, prayerLatitude: p[0], prayerLongitude: p[1], prayerMethod: p[2] });
                      } else {
                        patch({ prayerCity: "Custom" });
                      }
                    }}
                  />
                </div>
                {config.prayerCity === "Custom" && (
                  <div className="setting-row">
                    <span>Coordinates (Lat / Lon)</span>
                    <div style={{ display: "flex", gap: 8 }}>
                      <input
                        type="text"
                        inputMode="decimal"
                        aria-label="Latitude"
                        className="pill-select"
                        style={{ width: 96 }}
                        value={coordDraft?.lat ?? String(config.prayerLatitude)}
                        onChange={(e) => {
                          const raw = e.target.value;
                          setCoordDraft((prev) => ({ lat: raw, lon: prev?.lon ?? String(config.prayerLongitude) }));
                          const n = Number(raw);
                          if (raw.trim() !== "" && Number.isFinite(n)) patch({ prayerLatitude: n }, false);
                        }}
                        onBlur={() => setCoordDraft(null)}
                      />
                      <input
                        type="text"
                        inputMode="decimal"
                        aria-label="Longitude"
                        className="pill-select"
                        style={{ width: 96 }}
                        value={coordDraft?.lon ?? String(config.prayerLongitude)}
                        onChange={(e) => {
                          const raw = e.target.value;
                          setCoordDraft((prev) => ({ lat: prev?.lat ?? String(config.prayerLatitude), lon: raw }));
                          const n = Number(raw);
                          if (raw.trim() !== "" && Number.isFinite(n)) patch({ prayerLongitude: n }, false);
                        }}
                        onBlur={() => setCoordDraft(null)}
                      />
                    </div>
                  </div>
                )}
                <div className="setting-row">
                  <span>Calculation Method</span>
                  <PillSelect
                    label="Calculation Method"
                    value={config.prayerMethod || "Karachi"}
                    options={[
                      { value: "Karachi", label: "Karachi" },
                      { value: "MWL", label: "Muslim World League" },
                      { value: "ISNA", label: "ISNA" },
                      { value: "Egyptian", label: "Egyptian" },
                      { value: "UmmAlQura", label: "Umm al-Qura" },
                    ]}
                    onChange={(v) => patch({ prayerMethod: v })}
                  />
                </div>
                <div className="setting-row">
                  <span>Pre-Adhan Reminder</span>
                  <PillSelect
                    label="Pre-Adhan Reminder"
                    value={String(config.prayerReminderMinutes ?? 10)}
                    options={[
                      { value: "0", label: "Off" },
                      { value: "5", label: "5 min before" },
                      { value: "10", label: "10 min before" },
                      { value: "15", label: "15 min before" },
                    ]}
                    onChange={(v) => patch({ prayerReminderMinutes: Number(v) })}
                  />
                </div>
              </>
            )}
          </div>
        )}

        {tab === "widgets" && (
          <div className="setting-group">
            <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 12, marginBottom: 16 }}>
              <div className="setting-card">
                <div>
                  <div style={{ fontWeight: 600 }}>Desktop Clock</div>
                  <div className="muted-label" style={{ fontSize: 12 }}>Direct2D · {config.clockStyle}</div>
                </div>
                <input type="checkbox" checked={config.clockEnabled} onChange={(e) => patch({ clockEnabled: e.target.checked })} />
              </div>
              <div className="setting-card">
                <div>
                  <div style={{ fontWeight: 600 }}>Vinyl Player Preset</div>
                  <div className="muted-label" style={{ fontSize: 12 }}>SMTC in Notch · {config.vinylStyle}</div>
                </div>
                <input type="checkbox" checked={config.vinylEnabled} onChange={(e) => patch({ vinylEnabled: e.target.checked })} />
              </div>
              <div className="setting-card">
                <div>
                  <div style={{ fontWeight: 600 }}>Calendar &amp; Agenda</div>
                  <div className="muted-label" style={{ fontSize: 12 }}>Dock Calendar · .ics feed</div>
                </div>
                <input type="checkbox" checked={config.calendarEnabled} onChange={(e) => patch({ calendarEnabled: e.target.checked })} />
              </div>
              <div className="setting-card">
                <div>
                  <div style={{ fontWeight: 600 }}>Sticky Memo Preset</div>
                  <div className="muted-label" style={{ fontSize: 12 }}>Layout preset · {config.memoStyle}</div>
                </div>
                <input type="checkbox" checked={config.memoEnabled} onChange={(e) => patch({ memoEnabled: e.target.checked })} />
              </div>
            </div>

            <div className="setting-row">
              <span>Clock Style</span>
              <PillSelect
                label="Clock Style"
                value={config.clockStyle}
                options={[
                  { value: "liquid", label: "Liquid Glass" },
                  { value: "glass", label: "Glass Card" },
                  { value: "sonoma", label: "Sonoma" },
                ]}
                onChange={(v) => patch({ clockStyle: v })}
              />
            </div>
            <div className="setting-row">
              <span>Clock Alignment</span>
              <PillSelect
                label="Clock Alignment"
                value={config.clockAlign}
                options={[
                  { value: "left", label: "Left" },
                  { value: "center", label: "Center" },
                  { value: "right", label: "Right" },
                ]}
                onChange={(v) => patch({ clockAlign: v })}
              />
            </div>
            <div className="setting-row">
              <span>Clock Size: {config.clockSize}px</span>
              <input type="range" min={56} max={180} value={config.clockSize} onChange={(e) => patch({ clockSize: Number(e.target.value) }, false)} />
            </div>
            <div className="setting-row">
              <div>
                <div>iCal (.ics) Feed URL</div>
                {feedStatus && <div className="muted-label" style={{ fontSize: 11 }}>{feedStatus}</div>}
              </div>
              <div style={{ display: "flex", gap: 6, alignItems: "center" }}>
                <input
                  type="text"
                  className="pill-select"
                  style={{ width: 220 }}
                  placeholder="https://calendar.google.com/..."
                  value={config.calendarIcsUrl}
                  onChange={(e) => {
                    setFeedStatus("");
                    patch({ calendarIcsUrl: e.target.value }, false);
                  }}
                />
                <button
                  className="icon-btn"
                  onClick={() => {
                    if (!isValidHttpsUrl(config.calendarIcsUrl)) {
                      setFeedStatus("Enter a valid https:// URL");
                      return;
                    }
                    setFeedStatus("Checking...");
                    invoke<IcsEvent[]>("fetch_ics_agenda", { url: config.calendarIcsUrl })
                      .then((ev) => setFeedStatus(`Loaded ${ev.length} events`))
                      .catch(() => setFeedStatus("Failed to load feed"));
                  }}
                >
                  Test
                </button>
              </div>
            </div>
          </div>
        )}

        {tab === "behavior" && (
          <div className="setting-group">
            <div className="setting-row">
              <span>{STRINGS.genieEffect}</span>
              <input type="checkbox" checked={config.genieEffect} onChange={(e) => patch({ genieEffect: e.target.checked })} />
            </div>
            <div className="setting-row">
              <span>Use Windows Key for Spotlight (Ctrl+Esc fallback)</span>
              <input
                type="checkbox"
                checked={config.useWinKeyForLaunchpad}
                onChange={(e) => patch({ useWinKeyForLaunchpad: e.target.checked })}
              />
            </div>
            <div className="setting-row">
              <span>Hide Windows Taskbar (Opt-in)</span>
              <input
                type="checkbox"
                checked={config.hideWindowsTaskbar}
                onChange={(e) => patch({ hideWindowsTaskbar: e.target.checked })}
              />
            </div>
          </div>
        )}
      </main>
    </div>
  );
}
