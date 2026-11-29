import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { openUrl } from "@tauri-apps/plugin-opener";
import { open } from "@tauri-apps/plugin-dialog";
import { pulseAsciiShockwave, setAsciiThemeActive } from "./ascii-theme";

type ModFormat = "darktide_lua" | "unreal_pak" | "source2_vpk" | "folder_mods";

type ModRow = {
  name: string;
  enabled: boolean;
  version: string | null;
  author: string | null;
  missing: string[];
  nexus_url: string | null;
  kind?: string | null;
  contents?: string[];
};

type RonStatus = {
  mod_io_files: number;
  ue4ss_installed: boolean;
  loose_paks_in_root: string[];
};

type IncomingRow = {
  id: string;
  label: string;
  kind: string;
  installable: boolean;
};

type GameProfile = {
  id: string;
  title: string;
  path: string;
  format?: ModFormat;
  mods_dir?: string;
  steam_app_id?: number;
  steam_dir_name?: string;
  nexus_domain?: string;
  executable?: string;
};

type Settings = {
  game_dir: string | null;
  downloads_dir: string | null;
  active_game: string | null;
  games: GameProfile[];
  pack?: string[];
  theme?: string | null;
};

type NxmTransferEvent = {
  key: string;
  stage: "connecting" | "downloading" | "done" | "error";
  label: string;
  written: number;
  total: number | null;
};

const KEY_PAGE = "https://www.nexusmods.com/users/myaccount?tab=api%20access";
const REDUCED_MOTION = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;

let currentMods: ModRow[] = [];
let knownSettings: Settings = { game_dir: null, downloads_dir: null, active_game: null, games: [] };
let knownDirs: string[] = [];
let currentGameId = "darktide";
let currentPlace: "home" | "settings" = "home";
let currentFilter: "all" | "enabled" | "disabled" | "pack" = "all";
let searchQuery = "";
let modsLoaded = false;
let expanded: string | null = null;
let pendingDelete: string | null = null;
let pendingInstall = "";
let dragging = "";
let writing = false;
let pack: string[] = [];
let listsGeneration = 0;
let incomingGeneration = 0;
let lastHeroUrl = "";
let renderedGameId = "";
let currentTheme: "default" | "ascii" =
  localStorage.getItem("mm-theme") === "ascii" ? "ascii" : "default";
const activeTransfers = new Map<string, NxmTransferEvent>();

const cardElements = new Map<string, HTMLLIElement>();

function applyTheme(theme: "default" | "ascii", persistBackend = false) {
  currentTheme = theme;
  localStorage.setItem("mm-theme", theme);
  setAsciiThemeActive(theme === "ascii");

  const chip = document.querySelector<HTMLElement>("#theme-active-chip");
  if (chip) {
    chip.textContent = theme === "ascii" ? "Astral ASCII" : "Obsidian";
    chip.classList.toggle("is-ok", theme === "ascii");
  }
  document.querySelectorAll<HTMLButtonElement>("[data-theme-choice]").forEach((btn) => {
    const selected = btn.dataset.themeChoice === theme;
    btn.classList.toggle("is-active", selected);
    btn.setAttribute("aria-checked", String(selected));
  });

  if (persistBackend) {
    void invoke("set_theme", { theme }).catch(() => {});
  }
}

function formatMegabytes(bytes: number): string {
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

function renderActiveTransfers() {
  const list = must<HTMLElement>("#nxm-transfers");
  list.hidden = activeTransfers.size === 0;
  list.replaceChildren();
  for (const item of activeTransfers.values()) {
    const li = document.createElement("li");
    li.className = "nxm-transfer-card";
    const head = document.createElement("div");
    head.className = "nxm-transfer-head";
    const title = document.createElement("span");
    title.textContent = item.label;
    const pctSpan = document.createElement("span");
    const pct =
      item.total && item.total > 0
        ? Math.min(100, Math.round((item.written / item.total) * 100))
        : null;
    pctSpan.textContent =
      item.stage === "connecting"
        ? "Connecting…"
        : pct !== null
          ? `${pct}%`
          : formatMegabytes(item.written);
    head.append(title, pctSpan);

    const meta = document.createElement("p");
    meta.className = "nxm-transfer-meta";
    meta.textContent =
      item.stage === "connecting"
        ? "Requesting Nexus download mirror…"
        : item.total && item.total > 0
          ? `${formatMegabytes(item.written)} / ${formatMegabytes(item.total)}`
          : `Downloaded ${formatMegabytes(item.written)}`;

    const bar = document.createElement("div");
    bar.className = pct === null ? "nxm-bar is-indeterminate" : "nxm-bar";
    const fill = document.createElement("i");
    if (pct !== null) fill.style.width = `${pct}%`;
    bar.append(fill);

    li.append(head, meta, bar);
    list.append(li);
  }
  const hasAnyRows =
    activeTransfers.size > 0 ||
    must<HTMLElement>("#incoming-rows").children.length > 0 ||
    !must<HTMLElement>("#unrecognized").hidden;
  must<HTMLElement>("#incoming-empty").hidden = hasAnyRows;
}

function handleNxmTransfer(payload: NxmTransferEvent) {
  const incomingCol = must<HTMLElement>(".incoming-col");
  if (payload.stage === "connecting") {
    activeTransfers.set(payload.key, payload);
    if (currentPlace !== "home") showPlace("home");
    must<HTMLElement>(".workspace").scrollTo({ top: 0, behavior: REDUCED_MOTION() ? "auto" : "smooth" });
    incomingCol.classList.add("is-capturing");
    window.setTimeout(() => incomingCol.classList.remove("is-capturing"), 1800);
    pulseAsciiShockwave(1.4);
    toast(`Nexus link captured — downloading ${payload.label}…`, "info");
  } else if (payload.stage === "downloading") {
    activeTransfers.set(payload.key, payload);
  } else if (payload.stage === "done") {
    activeTransfers.delete(payload.key);
    pulseAsciiShockwave(1.2);
    toast(`Download ready in Incoming: ${payload.label}`, "success");
  } else if (payload.stage === "error") {
    activeTransfers.delete(payload.key);
  }
  renderActiveTransfers();
}

function must<T extends Element = HTMLElement>(selector: string): T {
  const found = document.querySelector<T>(selector);
  if (!found) throw new Error(`Missing ${selector}`);
  return found;
}

function message(err: unknown): string {
  if (typeof err === "string" && err.trim()) return err;
  if (err instanceof Error && err.message.trim()) return err.message;
  return "Something went wrong.";
}

function button(label: string, className: string, onClick: () => void): HTMLButtonElement {
  const el = document.createElement("button");
  el.type = "button";
  el.className = className;
  el.textContent = label;
  el.addEventListener("click", onClick);
  return el;
}

function toast(text: string, kind: "error" | "success" | "info" = "info") {
  if (!text.trim()) return;
  const stack = must<HTMLElement>("#toast-stack");
  const item = document.createElement("div");
  item.className = `toast is-${kind}`;
  const span = document.createElement("span");
  span.textContent = text;
  const close = button("✕", "toast-close", () => dismissToast(item));
  close.setAttribute("aria-label", "Dismiss notification");
  item.append(span, close);
  stack.append(item);
  if (kind !== "error") {
    window.setTimeout(() => dismissToast(item), 3800);
  }
}

function dismissToast(item: HTMLElement) {
  if (item.classList.contains("is-leaving")) return;
  item.classList.add("is-leaving");
  window.setTimeout(() => item.remove(), REDUCED_MOTION() ? 0 : 210);
}

async function selectDirectory(title: string): Promise<string | null> {
  const selected = await open({ directory: true, multiple: false, title });
  return typeof selected === "string" ? selected : null;
}

function sameOrder(left: string[], right: string[]): boolean {
  return left.length === right.length && left.every((name, index) => name === right[index]);
}

function insertBefore(names: string[], from: string, target: string): string[] {
  if (from === target) return names;
  const next = names.filter((name) => name !== from);
  const index = next.indexOf(target);
  if (index < 0) return names;
  next.splice(index, 0, from);
  return next;
}

function activeProfile(): GameProfile | undefined {
  return knownSettings.games.find((game) => game.id === currentGameId);
}

function activeFormat(): ModFormat {
  const profile = activeProfile();
  if (profile?.format) return profile.format;
  if (currentGameId === "ready_or_not") return "unreal_pak";
  if (currentGameId === "deadlock") return "source2_vpk";
  if (currentGameId === "darktide") return "darktide_lua";
  return "folder_mods";
}

function supportsLoadOrder(): boolean {
  const fmt = activeFormat();
  return fmt === "darktide_lua" || fmt === "source2_vpk";
}

function supportsPatch(): boolean {
  const fmt = activeFormat();
  return (
    (currentGameId === "darktide" && fmt === "darktide_lua") ||
    (currentGameId === "deadlock" && fmt === "source2_vpk")
  );
}

function folderKnown(): boolean {
  return Boolean(knownSettings.game_dir) || knownDirs.length === 1;
}

function formatLabel(format: ModFormat): string {
  switch (format) {
    case "darktide_lua":
      return "Lua + Load Order";
    case "unreal_pak":
      return "Unreal .pak";
    case "source2_vpk":
      return "Source 2 .vpk";
    case "folder_mods":
      return "Folder Mods";
  }
}

function formatShortTag(game: GameProfile): string {
  const fmt =
    game.format ??
    (game.id === "darktide"
      ? "darktide_lua"
      : game.id === "ready_or_not"
        ? "unreal_pak"
        : game.id === "deadlock"
          ? "source2_vpk"
          : "folder_mods");
  if (fmt === "darktide_lua") return "LUA";
  if (fmt === "unreal_pak") return "PAK";
  if (fmt === "source2_vpk") return "VPK";
  return "DIR";
}

function heroUrlForGame(gameId: string, profile?: GameProfile): string | null {
  const appId =
    profile?.steam_app_id ??
    (gameId === "darktide"
      ? 1361210
      : gameId === "ready_or_not"
        ? 1144200
        : gameId === "deadlock"
          ? 1422450
          : undefined);
  return appId
    ? `https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/${appId}/library_hero.jpg`
    : null;
}

function dismissStartupScreen() {
  const screen = must<HTMLElement>("#startup-screen");
  if (screen.hidden || screen.classList.contains("is-leaving")) return;
  if (REDUCED_MOTION()) {
    screen.hidden = true;
    return;
  }
  screen.classList.add("is-leaving");
  window.setTimeout(() => {
    screen.hidden = true;
  }, 400);
}

function syncRailPill(containerSelector: string, pillSelector: string) {
  const container = document.querySelector<HTMLElement>(containerSelector);
  const pill = document.querySelector<HTMLElement>(pillSelector);
  if (!container || !pill) return;
  const active = container.querySelector<HTMLElement>('[aria-pressed="true"]');
  if (!active) {
    pill.hidden = true;
    return;
  }
  pill.hidden = false;
  pill.style.height = `${active.offsetHeight}px`;
  pill.style.transform = `translateY(${active.offsetTop}px)`;
}

function showNotice(text: string) {
  must<HTMLElement>("#notice-text").textContent = text;
  must<HTMLElement>("#notice").hidden = false;
  must<HTMLElement>("#link-state").textContent = text;
}

function showPlace(place: string) {
  if (place !== "home" && place !== "settings") return;
  const changed = currentPlace !== place;
  currentPlace = place;
  document.querySelectorAll<HTMLElement>("[data-place-panel]").forEach((panel) => {
    const active = panel.dataset.placePanel === place;
    panel.hidden = !active;
    panel.classList.toggle("is-active", active);
  });
  document.querySelectorAll<HTMLButtonElement>(".place").forEach((item) => {
    item.setAttribute("aria-pressed", String(item.dataset.place === place));
  });
  if (changed) {
    must<HTMLElement>(".workspace").scrollTop = 0;
  }
  syncRailPill(".places", "#nav-rail-pill");
  if (place === "home") void refreshIncoming();
}

async function run(task: () => Promise<void>, fault?: HTMLElement, successToast?: string) {
  if (writing) return;
  writing = true;
  if (fault) fault.textContent = "";
  try {
    await task();
    await refreshLists();
    if (successToast) toast(successToast, "success");
  } catch (err) {
    const msg = message(err);
    if (fault) fault.textContent = msg;
    else toast(msg, "error");
  } finally {
    writing = false;
  }
}

async function saveOrder(names: string[], fault: HTMLElement) {
  const current = currentMods.map((row) => row.name);
  if (sameOrder(names, current)) return;
  await run(async () => {
    await invoke("reorder", { names });
  }, fault);
}

function clearDropTargets() {
  document.querySelectorAll(".drop-target").forEach((item) => item.classList.remove("drop-target"));
}

function renderChoices(dirs: string[], gameId: string) {
  const box = must<HTMLElement>("#game-choice");
  const list = must<HTMLElement>("#game-choice-list");
  const fault = must<HTMLElement>("#choice-fault");
  box.hidden = dirs.length < 2;
  list.replaceChildren();
  if (dirs.length < 2) return;
  for (const path of dirs) {
    const choice = button(path, "path-choice", () => {
      void run(
        async () => {
          await invoke("add_game", { gameId, path });
        },
        fault,
        "Game folder saved.",
      );
    });
    list.append(choice);
  }
}

function updateHeroPhoto(url: string | null) {
  const photo = must<HTMLImageElement>("#game-photo");
  if (!url) {
    lastHeroUrl = "";
    photo.classList.remove("is-ready");
    photo.removeAttribute("src");
    return;
  }
  if (url === lastHeroUrl && photo.classList.contains("is-ready")) return;
  lastHeroUrl = url;
  photo.classList.remove("is-ready");
  photo.onload = () => {
    if (lastHeroUrl === url) photo.classList.add("is-ready");
  };
  photo.onerror = () => {
    photo.classList.remove("is-ready");
  };
  photo.src = url;
}

function renderStatsAndPatch(patchStatus?: string) {
  const enabledCount = currentMods.filter((m) => m.enabled).length;
  must<HTMLElement>("#stats-text").textContent =
    currentMods.length > 0
      ? `${enabledCount} / ${currentMods.length} enabled`
      : "0 mods";

  const missingCount = currentMods.reduce(
    (sum, mod) => sum + (mod.enabled ? mod.missing.length : 0),
    0,
  );
  const depsPill = must<HTMLElement>("#deps-pill");
  depsPill.hidden = missingCount === 0;
  if (missingCount > 0) {
    must<HTMLElement>("#deps-text").textContent =
      missingCount === 1 ? "1 missing dependency" : `${missingCount} missing dependencies`;
  }

  const patchSupported = supportsPatch();
  const isDeadlock = currentGameId === "deadlock";
  const patchPill = must<HTMLElement>("#patch-pill");
  const enablePatchBtn = must<HTMLButtonElement>("#enable-patch");
  const deadlockBanner = must<HTMLElement>("#deadlock-patch-banner");
  patchPill.hidden = !patchSupported;
  enablePatchBtn.hidden = !patchSupported;
  enablePatchBtn.textContent = isDeadlock ? "Patch gameinfo.gi" : "Enable patch";
  must<HTMLElement>("#patch-settings-block").hidden = !patchSupported;
  must<HTMLElement>("#patch-settings-title").textContent = isDeadlock
    ? "Deadlock gameinfo.gi Mod Patch"
    : "Darktide Bundle Mod Patch";
  must<HTMLElement>("#patch-settings-copy").textContent = isDeadlock
    ? "Restore vanilla SearchPaths in game/citadel/gameinfo.gi if verifying integrity or troubleshooting."
    : "Restore unpatched Darktide bundle files if verifying integrity or troubleshooting.";

  if (!isDeadlock || !folderKnown()) {
    deadlockBanner.hidden = true;
  }

  if (patchStatus !== undefined && patchSupported) {
    const word = must<HTMLElement>("#patch-word");
    const dot = must<HTMLElement>("#patch-dot");
    dot.className = "dot";
    if (patchStatus === "on") {
      word.textContent = isDeadlock ? "gameinfo.gi: Patched" : "Patch: Active";
      dot.classList.add("dot-green");
      deadlockBanner.hidden = true;
    } else if (patchStatus === "removed") {
      word.textContent = isDeadlock ? "gameinfo.gi: Reset by update" : "Patch: Removed by update";
      dot.classList.add("dot-warn");
      if (isDeadlock && folderKnown()) {
        deadlockBanner.hidden = false;
        must<HTMLElement>("#deadlock-patch-title").textContent = "Deadlock update reset gameinfo.gi";
        must<HTMLElement>("#deadlock-patch-text").textContent =
          "A recent game update overwrote game/citadel/gameinfo.gi. Re-apply the patch to re-enable your VPK mods.";
      }
    } else if (patchStatus === "off") {
      word.textContent = isDeadlock ? "gameinfo.gi: Unpatched" : "Patch: Off";
      dot.classList.add("dot-off");
      if (isDeadlock && folderKnown()) {
        deadlockBanner.hidden = false;
        must<HTMLElement>("#deadlock-patch-title").textContent = "Deadlock gameinfo.gi is not patched";
        must<HTMLElement>("#deadlock-patch-text").textContent =
          "Patch game/citadel/gameinfo.gi so Source 2 loads VPK mods from citadel/addons.";
      }
    } else {
      word.textContent = `Patch: ${patchStatus}`;
      dot.classList.add("dot-off");
      deadlockBanner.hidden = true;
    }
  }
}

function renderSettings(settings: Settings) {
  const savedTheme = settings.theme === "ascii" ? "ascii" : "default";
  if (settings.theme !== undefined && savedTheme !== currentTheme) {
    applyTheme(savedTheme, false);
  }
  const nextGameId = settings.active_game ?? "darktide";
  const switchedGame = renderedGameId !== "" && renderedGameId !== nextGameId;
  currentGameId = nextGameId;
  pack = settings.pack ?? [];

  const packBadge = must<HTMLElement>("#pack-count");
  packBadge.textContent = pack.length ? `Pack · ${pack.length}` : "Pack · 0";
  packBadge.classList.toggle("has-items", pack.length > 0);
  must<HTMLButtonElement>("#pack-clear").hidden = pack.length === 0;

  const active = activeProfile();
  const titleEl = must<HTMLElement>("#game-title");
  const nextTitle =
    active?.title ??
    (currentGameId === "ready_or_not"
      ? "Ready or Not"
      : currentGameId === "deadlock"
        ? "Deadlock"
        : "Darktide");
  if (switchedGame && !REDUCED_MOTION()) {
    titleEl.classList.add("is-switching");
    window.setTimeout(() => {
      titleEl.textContent = nextTitle;
      titleEl.classList.remove("is-switching");
    }, 110);
  } else {
    titleEl.textContent = nextTitle;
  }

  must<HTMLElement>("#game-format-badge").textContent = formatLabel(activeFormat());
  updateHeroPhoto(heroUrlForGame(currentGameId, active));
  renderGameTabs(settings.games, currentGameId);

  const canLaunch =
    Boolean(active?.steam_app_id) ||
    currentGameId === "darktide" ||
    currentGameId === "ready_or_not" ||
    currentGameId === "deadlock";
  const playBtn = must<HTMLButtonElement>("#launch-game");
  playBtn.disabled = !canLaunch;
  playBtn.title = canLaunch ? `Launch ${nextTitle} via Steam` : "Set a Steam App ID in Settings to launch via Steam";

  const canAutoFind =
    Boolean(active?.steam_dir_name) ||
    currentGameId === "darktide" ||
    currentGameId === "ready_or_not" ||
    currentGameId === "deadlock";
  must<HTMLButtonElement>("#auto-find").hidden = !canAutoFind;
  must<HTMLButtonElement>("#open-mods-folder").hidden = !folderKnown();

  const removeBtn = must<HTMLButtonElement>("#remove-active-game");
  removeBtn.hidden = !active;

  const label = settings.game_dir
    ? settings.game_dir
    : knownDirs.length === 1
      ? (knownDirs[0] ?? "No game folder set.")
      : "No game folder set.";
  must<HTMLElement>("#game-current").textContent = label;

  const saved = must<HTMLElement>("#game-saved");
  const hint = must<HTMLElement>("#game-hint");
  if (settings.game_dir) {
    saved.textContent = settings.game_dir;
    hint.textContent = "";
  } else if (knownDirs.length === 1) {
    saved.textContent = knownDirs[0] ?? "";
    hint.textContent = "Detected in Steam. Save the folder to pin it.";
  } else {
    saved.textContent = "No game folder set.";
    hint.textContent = "";
  }
  must<HTMLElement>("#downloads-current").textContent =
    settings.downloads_dir ?? "No downloads folder set.";
}

function renderGameTabs(games: GameProfile[], active: string) {
  const tabs = must<HTMLElement>("#game-tabs");
  const list: GameProfile[] =
    games.length > 0
      ? games
      : [{ id: "darktide", title: "Darktide", path: "" }];

  const items = list.map((game) => {
    const tab = document.createElement("button");
    tab.type = "button";
    tab.className = "game-tab";
    tab.setAttribute("aria-pressed", String(game.id === active));

    const dot = document.createElement("span");
    dot.className = "game-tab-dot";
    dot.setAttribute("aria-hidden", "true");

    const title = document.createElement("span");
    title.className = "game-tab-title";
    title.textContent = game.title;

    const tag = document.createElement("span");
    tag.className = "game-tab-tag";
    tag.textContent = formatShortTag(game);

    tab.append(dot, title, tag);
    tab.addEventListener("click", () => {
      if (game.id === currentGameId && games.some((g) => g.id === game.id)) {
        if (currentPlace !== "home") showPlace("home");
        return;
      }
      if (!games.some((g) => g.id === game.id)) {
        showPlace("settings");
        return;
      }
      expanded = null;
      pendingDelete = null;
      void run(async () => {
        await invoke("select_game", { gameId: game.id });
      });
    });
    return tab;
  });

  const add = button("+ Add game", "game-tab add", () => openAddGameCard());
  tabs.replaceChildren(...items, add);
  requestAnimationFrame(() => syncRailPill("#game-tabs", "#game-rail-pill"));
}

function openAddGameCard() {
  showPlace("settings");
  const selector = must<HTMLSelectElement>("#add-game-id");
  selector.value =
    ["darktide", "ready_or_not", "deadlock"].find(
      (id) => !knownSettings.games.some((game) => game.id === id),
    ) ?? "deadlock";
  const card = must<HTMLElement>("#add-game-card");
  card.scrollIntoView({ behavior: REDUCED_MOTION() ? "auto" : "smooth", block: "nearest" });
  must<HTMLInputElement>("#add-game-path").focus();
}

function renderFolderNotes() {
  const known = Boolean(knownSettings.game_dir) || knownDirs.length === 1;
  const choosing = knownDirs.length > 1;
  must<HTMLElement>("#mods-need-folder").hidden = known || choosing || !modsLoaded;
  must<HTMLElement>("#onboard-auto").hidden =
    !(
      Boolean(activeProfile()?.steam_dir_name) ||
      currentGameId === "darktide" ||
      currentGameId === "ready_or_not" ||
      currentGameId === "deadlock"
    );

  if (currentGameId !== "darktide") {
    must<HTMLElement>("#framework-missing").hidden = true;
    return;
  }
  const missing =
    modsLoaded && known && currentMods.length > 0 && !currentMods.some((row) => row.name.toLowerCase() === "dmf");
  must<HTMLElement>("#framework-missing").hidden = !missing;
}

function visibleMods(mods: ModRow[]): ModRow[] {
  const q = searchQuery.trim().toLowerCase();
  return mods.filter((row) => {
    if (currentFilter === "enabled" && !row.enabled) return false;
    if (currentFilter === "disabled" && row.enabled) return false;
    if (currentFilter === "pack" && !pack.includes(row.name)) return false;
    if (!q) return true;
    return (
      row.name.toLowerCase().includes(q) ||
      (row.author?.toLowerCase().includes(q) ?? false)
    );
  });
}

function renderMods(mods: ModRow[]) {
  const list = must<HTMLOListElement>("#mod-list");
  const listFault = must<HTMLElement>("#mods-fault");
  must<HTMLElement>("#mods-loading").hidden = true;

  const gameChanged = renderedGameId !== currentGameId;
  if (gameChanged) {
    cardElements.clear();
    list.replaceChildren();
    renderedGameId = currentGameId;
  }

  const prevTops = new Map<string, number>();
  if (!gameChanged && !REDUCED_MOTION()) {
    for (const [name, el] of cardElements.entries()) {
      if (el.isConnected) prevTops.set(name, el.getBoundingClientRect().top);
    }
  }

  const filtered = visibleMods(mods);
  const keepNames = new Set(filtered.map((m) => m.name));

  for (const [name, el] of [...cardElements.entries()]) {
    if (!keepNames.has(name)) {
      el.remove();
      cardElements.delete(name);
    }
  }

  filtered.forEach((row, visibleIndex) => {
    const fullIndex = mods.findIndex((m) => m.name === row.name);
    let el = cardElements.get(row.name);
    if (!el) {
      el = createModCard(row.name, listFault);
      if (!REDUCED_MOTION()) {
        el.classList.add("is-entering");
        el.style.setProperty("--stagger", `${Math.min(visibleIndex * 18, 220)}ms`);
        el.addEventListener(
          "animationend",
          () => {
            el?.classList.remove("is-entering");
            el?.style.removeProperty("--stagger");
          },
          { once: true },
        );
      }
      cardElements.set(row.name, el);
    }
    updateModCard(el, row, fullIndex, mods.length, listFault);
    const currentAtSlot = list.children[visibleIndex];
    if (currentAtSlot !== el) {
      list.insertBefore(el, currentAtSlot ?? null);
    }
  });

  if (prevTops.size > 0 && !REDUCED_MOTION()) {
    for (const [name, el] of cardElements.entries()) {
      const oldTop = prevTops.get(name);
      if (oldTop === undefined) continue;
      const newTop = el.getBoundingClientRect().top;
      const deltaY = oldTop - newTop;
      if (Math.abs(deltaY) > 1) {
        el.animate(
          [
            { transform: `translateY(${deltaY}px)` },
            { transform: "translateY(0)" },
          ],
          { duration: 250, easing: "cubic-bezier(0.22, 1, 0.36, 1)" },
        );
      }
    }
  }

  const emptyBox = must<HTMLElement>("#mods-empty");
  if (!folderKnown()) {
    emptyBox.hidden = true;
  } else if (mods.length === 0) {
    emptyBox.hidden = false;
    must<HTMLElement>("#mods-empty-title").textContent = "No mods installed yet";
    must<HTMLElement>("#mods-empty-copy").textContent =
      "Download a mod from Nexus or import a shared pack ZIP to get started.";
  } else if (filtered.length === 0) {
    emptyBox.hidden = false;
    must<HTMLElement>("#mods-empty-title").textContent = "No matching mods";
    must<HTMLElement>("#mods-empty-copy").textContent =
      "Try clearing your search filter or switching tabs.";
  } else {
    emptyBox.hidden = true;
  }

  renderFolderNotes();
}

function createModCard(modName: string, listFault: HTMLElement): HTMLLIElement {
  const item = document.createElement("li");
  item.className = "card";
  item.dataset.mod = modName;

  const main = document.createElement("div");
  main.className = "card-main";

  const order = document.createElement("span");
  order.className = "order";
  order.draggable = true;
  order.tabIndex = -1;
  order.addEventListener("dragstart", (event) => {
    dragging = modName;
    event.dataTransfer?.setData("text/plain", modName);
    if (event.dataTransfer) event.dataTransfer.effectAllowed = "move";
  });
  order.addEventListener("dragend", () => {
    dragging = "";
    clearDropTargets();
  });

  const body = document.createElement("div");
  body.className = "card-body";

  const nameBtn = document.createElement("button");
  nameBtn.type = "button";
  nameBtn.className = "name-btn";
  nameBtn.innerHTML = `<svg class="chevron" viewBox="0 0 16 16" fill="none" aria-hidden="true"><path d="m6 4 4 4-4 4" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/></svg><span class="name-text"></span>`;
  nameBtn.addEventListener("click", () => {
    expanded = expanded === modName ? null : modName;
    if (pendingDelete && pendingDelete !== expanded) pendingDelete = null;
    renderMods(currentMods);
  });

  const versionBadge = document.createElement("span");
  versionBadge.className = "meta-pill";
  const kindChip = document.createElement("span");
  kindChip.className = "kind-chip";
  kindChip.hidden = true;
  const warnBadge = document.createElement("span");
  warnBadge.className = "warn-dot";
  body.append(nameBtn, kindChip, versionBadge, warnBadge);

  const actions = document.createElement("div");
  actions.className = "card-actions";

  const upBtn = button("↑", "icon-action btn-up", () => {
    const idx = currentMods.findIndex((m) => m.name === modName);
    if (idx > 0) void moveMod(idx, -1, listFault);
  });
  upBtn.title = "Move earlier in load order";

  const downBtn = button("↓", "icon-action btn-down", () => {
    const idx = currentMods.findIndex((m) => m.name === modName);
    if (idx >= 0 && idx < currentMods.length - 1) void moveMod(idx, 1, listFault);
  });
  downBtn.title = "Move later in load order";

  const packBtn = button("Pack", "icon-action btn-pack", () => {
    const packed = pack.includes(modName);
    const names = packed ? pack.filter((item) => item !== modName) : [...pack, modName];
    void run(async () => {
      await invoke("set_pack", { names });
    }, listFault);
  });

  const toggleBtn = document.createElement("button");
  toggleBtn.type = "button";
  toggleBtn.className = "mod-switch";
  toggleBtn.setAttribute("role", "switch");
  const thumb = document.createElement("span");
  thumb.className = "mod-switch-thumb";
  toggleBtn.append(thumb);
  toggleBtn.addEventListener("click", () => {
    const row = currentMods.find((m) => m.name === modName);
    if (!row || writing) return;
    const nextEnabled = !row.enabled;
    row.enabled = nextEnabled;
    pulseAsciiShockwave(0.7);
    updateModCard(item, row, currentMods.indexOf(row), currentMods.length, listFault);
    renderStatsAndPatch();
    void run(async () => {
      await invoke("set_enabled", { name: modName, enabled: nextEnabled });
    }, listFault);
  });

  actions.append(upBtn, downBtn, packBtn, toggleBtn);
  main.append(order, body, actions);

  const fault = document.createElement("p");
  fault.className = "fault card-fault";

  const collapse = document.createElement("div");
  collapse.className = "detail-collapse";
  const inner = document.createElement("div");
  inner.className = "detail-inner";
  const content = document.createElement("div");
  content.className = "detail-content";
  inner.append(content);
  collapse.append(inner);

  item.append(main, fault, collapse);

  item.addEventListener("dragover", (event) => {
    if (!supportsLoadOrder() || !dragging || dragging === modName) return;
    event.preventDefault();
    item.classList.add("drop-target");
  });
  item.addEventListener("dragleave", () => item.classList.remove("drop-target"));
  item.addEventListener("drop", (event) => {
    if (!supportsLoadOrder()) return;
    event.preventDefault();
    event.stopPropagation();
    item.classList.remove("drop-target");
    const from = event.dataTransfer?.getData("text/plain") || dragging;
    if (!from) return;
    const names = insertBefore(
      currentMods.map((mod) => mod.name),
      from,
      modName,
    );
    void saveOrder(names, listFault);
  });

  return item;
}

function updateModCard(
  item: HTMLLIElement,
  row: ModRow,
  index: number,
  total: number,
  _listFault: HTMLElement,
) {
  const ordered = supportsLoadOrder();
  const isExpanded = expanded === row.name;
  const packed = pack.includes(row.name);

  item.classList.toggle("is-off", !row.enabled);
  item.classList.toggle("in-pack", packed);
  item.classList.toggle("is-expanded", isExpanded);
  item.classList.toggle("no-order", !ordered);

  const order = item.querySelector<HTMLElement>(".order")!;
  order.hidden = !ordered;
  order.textContent = String(index + 1);
  order.setAttribute("aria-label", `Drag to reorder ${row.name}`);

  const nameBtn = item.querySelector<HTMLButtonElement>(".name-btn")!;
  nameBtn.setAttribute("aria-expanded", String(isExpanded));
  nameBtn.title = row.name;
  item.querySelector<HTMLElement>(".name-text")!.textContent = row.name;

  const versionBadge = item.querySelector<HTMLElement>(".meta-pill")!;
  versionBadge.hidden = !row.version;
  versionBadge.textContent = row.version ? `v${row.version.replace(/^v/i, "")}` : "";

  const kindChip = item.querySelector<HTMLElement>(".kind-chip")!;
  kindChip.className = "kind-chip";
  if (row.kind === "iostore") {
    kindChip.hidden = false;
    kindChip.textContent = "UE5 IoStore";
    kindChip.classList.add("is-iostore");
    kindChip.title = "Paired .pak + .utoc/.ucas container managed together";
  } else if (row.kind === "fmod_bank") {
    kindChip.hidden = false;
    kindChip.textContent = "FMOD Audio";
    kindChip.classList.add("is-bank");
    kindChip.title = "FMOD sound bank with automatic vanilla backup & restore";
  } else if (row.kind === "pak") {
    kindChip.hidden = false;
    kindChip.textContent = "PAK";
    kindChip.title = "Unreal .pak archive";
  } else if (row.kind && row.kind.startsWith("vpk")) {
    const slotLabel = row.kind.includes(":") ? row.kind.split(":")[1] : "VPK";
    kindChip.hidden = false;
    kindChip.textContent = slotLabel || "VPK";
    kindChip.classList.add("is-vpk");
    kindChip.title =
      slotLabel && slotLabel !== "VPK"
        ? `Source 2 VPK addon (${slotLabel}_dir.vpk in citadel/addons)`
        : "Disabled Source 2 VPK addon";
  } else {
    kindChip.hidden = true;
    kindChip.textContent = "";
    kindChip.title = "";
  }

  const warnBadge = item.querySelector<HTMLElement>(".warn-dot")!;
  warnBadge.hidden = row.missing.length === 0;
  warnBadge.textContent = row.missing.length > 0 ? `Missing ${row.missing.length}` : "";

  const upBtn = item.querySelector<HTMLButtonElement>(".btn-up")!;
  const downBtn = item.querySelector<HTMLButtonElement>(".btn-down")!;
  upBtn.hidden = !ordered;
  downBtn.hidden = !ordered;
  upBtn.disabled = index <= 0 || currentFilter !== "all" || searchQuery.trim().length > 0;
  downBtn.disabled = index >= total - 1 || currentFilter !== "all" || searchQuery.trim().length > 0;

  const packBtn = item.querySelector<HTMLButtonElement>(".btn-pack")!;
  packBtn.textContent = packed ? "✓ Pack" : "+ Pack";
  packBtn.classList.toggle("is-packed", packed);

  const toggleBtn = item.querySelector<HTMLButtonElement>(".mod-switch")!;
  toggleBtn.setAttribute("aria-checked", String(row.enabled));
  toggleBtn.setAttribute("aria-label", `${row.enabled ? "Disable" : "Enable"} ${row.name}`);

  const fault = item.querySelector<HTMLElement>(".card-fault")!;
  const content = item.querySelector<HTMLElement>(".detail-content")!;
  content.replaceChildren();

  const meta = document.createElement("div");
  meta.className = "detail-meta";
  meta.append(metaPair("Status", row.enabled ? "Enabled" : "Disabled"));
  if (row.version) meta.append(metaPair("Version", row.version));
  if (row.author) meta.append(metaPair("Author", row.author));
  content.append(meta);

  if (row.contents && row.contents.length > 0) {
    const filesBox = document.createElement("div");
    filesBox.className = "vpk-contents";
    const filesLabel = document.createElement("span");
    filesLabel.className = "vpk-contents-label";
    filesLabel.textContent = "Inside VPK:";
    const filesList = document.createElement("ul");
    filesList.className = "vpk-contents-list";
    for (const p of row.contents) {
      const li = document.createElement("li");
      li.textContent = p;
      filesList.append(li);
    }
    filesBox.append(filesLabel, filesList);
    content.append(filesBox);
  }

  if (activeFormat() === "source2_vpk") {
    const renameForm = document.createElement("form");
    renameForm.className = "rename-row";
    const renameInput = document.createElement("input");
    renameInput.type = "text";
    renameInput.value = row.name;
    renameInput.placeholder = "Custom mod name…";
    renameInput.autocomplete = "off";
    renameInput.spellcheck = false;
    renameInput.setAttribute("aria-label", `Rename ${row.name}`);
    const renameBtn = document.createElement("button");
    renameBtn.type = "submit";
    renameBtn.className = "ghost-btn";
    renameBtn.textContent = "Rename";
    renameForm.addEventListener("submit", (event) => {
      event.preventDefault();
      const nextName = renameInput.value.trim();
      if (!nextName || nextName === row.name) return;
      void run(
        async () => {
          const renamed = await invoke<string>("rename_mod", {
            name: row.name,
            newName: nextName,
          });
          expanded = renamed;
          cardElements.delete(row.name);
        },
        fault,
        `Renamed to ${nextName}.`,
      );
    });
    renameForm.append(renameInput, renameBtn);
    content.append(renameForm);
  }

  for (const dep of row.missing) {
    const lineItem = document.createElement("p");
    lineItem.className = "missing";
    lineItem.textContent = `Missing required mod: ${dep}`;
    content.append(lineItem);
  }

  const detailActions = document.createElement("div");
  detailActions.className = "row-actions";
  if (row.nexus_url) {
    const openBtn = button("Check Nexus / Open page ↗", "ghost-btn", () => {
      void (async () => {
        fault.textContent = "";
        try {
          const opened = await invoke<boolean>("open_update", { name: row.name });
          if (!opened) toast(`${row.name} is up to date on Nexus.`, "info");
        } catch (err) {
          fault.textContent = message(err);
        }
      })();
    });
    detailActions.append(openBtn);
  }

  if (pendingDelete === row.name) {
    content.append(detailActions);
    const confirm = document.createElement("div");
    confirm.className = "confirm";
    const ask = document.createElement("p");
    ask.textContent = `Remove "${row.name}" from this game?`;
    const yes = button("Delete mod", "danger", () => {
      if (!REDUCED_MOTION()) item.classList.add("is-removing");
      window.setTimeout(
        () => {
          void run(
            async () => {
              await invoke("remove_mod", { name: row.name });
              if (expanded === row.name) expanded = null;
              pendingDelete = null;
              cardElements.delete(row.name);
            },
            fault,
            `Removed ${row.name}.`,
          );
        },
        REDUCED_MOTION() ? 0 : 170,
      );
    });
    const no = button("Cancel", "subtle-btn", () => {
      pendingDelete = null;
      renderMods(currentMods);
    });
    confirm.append(ask, yes, no);
    content.append(confirm);
  } else {
    const remove = button("Delete", "danger-ghost", () => {
      pendingDelete = row.name;
      expanded = row.name;
      renderMods(currentMods);
    });
    detailActions.append(remove);
    content.append(detailActions);
  }
}

function metaPair(label: string, value: string): HTMLSpanElement {
  const wrap = document.createElement("span");
  wrap.textContent = `${label}: `;
  const strong = document.createElement("strong");
  strong.textContent = value;
  wrap.append(strong);
  return wrap;
}

async function moveMod(index: number, delta: number, fault: HTMLElement) {
  const names = currentMods.map((row) => row.name);
  const nextIndex = index + delta;
  if (nextIndex < 0 || nextIndex >= names.length) return;
  const next = names.slice();
  const [moved] = next.splice(index, 1);
  if (!moved) return;
  next.splice(nextIndex, 0, moved);
  await saveOrder(next, fault);
}

function archiveKey(id: string): string {
  return /^[0-9a-f]{64}--/i.test(id) ? id.slice(0, 64) : id;
}

function siblingMods(rows: IncomingRow[], row: IncomingRow): IncomingRow[] {
  const key = archiveKey(row.id);
  return rows.filter(
    (item) => item.kind === "mod" && item.installable && archiveKey(item.id) === key,
  );
}

function incomingItem(row: IncomingRow, allowInstall: boolean, rows: IncomingRow[]): HTMLLIElement {
  const item = document.createElement("li");
  item.className = "incoming-row";

  const top = document.createElement("div");
  top.className = "incoming-top";
  const label = document.createElement("p");
  label.className = "label";
  label.textContent = row.label || "Download";
  top.append(label);

  if (row.kind !== "unknown") {
    const tag = document.createElement("span");
    tag.className = "kind-tag";
    tag.textContent = row.kind;
    top.append(tag);
  }
  item.append(top);

  const fault = document.createElement("p");
  fault.className = "fault";
  const actions = document.createElement("div");
  actions.className = "row-actions";

  const performInstall = (targetId: string, toastLabel: string) => {
    if (!REDUCED_MOTION()) item.classList.add("is-removing");
    window.setTimeout(
      () => {
        void run(
          async () => {
            await invoke("confirm_install", { id: targetId });
          },
          fault,
          `Installed ${toastLabel}.`,
        ).finally(() => {
          item.classList.remove("is-removing");
        });
      },
      REDUCED_MOTION() ? 0 : 150,
    );
  };

  if (allowInstall && row.kind === "pack" && row.installable) {
    actions.append(
      button("Install pack", "primary", () => performInstall(row.id, row.label)),
    );
  } else if (allowInstall && row.kind !== "unknown" && row.installable) {
    const siblings = siblingMods(rows, row);
    if (pendingInstall === row.id && siblings.length > 1) {
      const ask = document.createElement("p");
      ask.className = "quiet";
      ask.style.flexBasis = "100%";
      ask.style.margin = "0";
      ask.textContent = "Install only this mod, or the whole archive?";
      const only = button("Only this", "primary", () => {
        pendingInstall = "";
        performInstall(row.id, row.label);
      });
      const whole = button("Whole archive", "ghost-btn", () => {
        pendingInstall = "";
        performInstall(archiveKey(row.id), "archive");
      });
      const cancel = button("Cancel", "subtle-btn", () => {
        pendingInstall = "";
        renderIncoming(rows);
      });
      actions.append(ask, only, whole, cancel);
    } else {
      actions.append(
        button("Install", "primary", () => {
          if (siblings.length > 1) {
            pendingInstall = row.id;
            renderIncoming(rows);
            return;
          }
          performInstall(row.id, row.label);
        }),
      );
    }
  }

  actions.append(
    button("Skip", "subtle-btn", () => {
      if (!REDUCED_MOTION()) item.classList.add("is-removing");
      window.setTimeout(
        () => {
          void run(async () => {
            await invoke("skip_incoming", { id: row.id });
          }, fault).finally(() => item.classList.remove("is-removing"));
        },
        REDUCED_MOTION() ? 0 : 150,
      );
    }),
  );

  item.append(actions, fault);
  return item;
}

function renderIncoming(rows: IncomingRow[]) {
  const known = rows.filter((row) => row.kind !== "unknown");
  const unknown = rows.filter((row) => row.kind === "unknown");

  const badge = must<HTMLElement>("#incoming-badge");
  badge.hidden = known.length === 0;
  badge.textContent = String(known.length);

  const list = must<HTMLElement>("#incoming-rows");
  const hiddenList = must<HTMLElement>("#unrecognized-rows");
  const section = must<HTMLElement>("#unrecognized");

  list.replaceChildren(...known.map((row) => incomingItem(row, true, rows)));
  hiddenList.replaceChildren(...unknown.map((row) => incomingItem(row, false, rows)));
  section.hidden = unknown.length === 0;
  must<HTMLElement>("#unrecognized-count").textContent = String(unknown.length);
  must<HTMLElement>("#incoming-unset").hidden = true;
  must<HTMLElement>("#incoming-empty").hidden =
    activeTransfers.size > 0 || known.length > 0 || unknown.length > 0;
}

async function refreshIncoming() {
  const generation = ++incomingGeneration;
  try {
    const rows = await invoke<IncomingRow[]>("incoming");
    if (generation !== incomingGeneration) return;
    must<HTMLElement>("#incoming-fault").textContent = "";
    must<HTMLElement>("#incoming-loading").hidden = true;
    renderIncoming(rows);
  } catch (err) {
    if (generation !== incomingGeneration) return;
    must<HTMLElement>("#incoming-loading").hidden = true;
    must<HTMLElement>("#incoming-fault").textContent = message(err);
  }
}

function renderRonStatus(status?: RonStatus) {
  const isRon = currentGameId === "ready_or_not" && folderKnown();
  const ue4ssPill = must<HTMLElement>("#ue4ss-pill");
  const modioBanner = must<HTMLElement>("#ron-modio-banner");
  const looseBanner = must<HTMLElement>("#ron-loose-banner");

  if (!isRon || !status) {
    ue4ssPill.hidden = true;
    modioBanner.hidden = true;
    looseBanner.hidden = true;
    return;
  }

  ue4ssPill.hidden = !status.ue4ss_installed;
  modioBanner.hidden = status.mod_io_files === 0;
  if (status.mod_io_files > 0) {
    must<HTMLElement>("#ron-modio-text").textContent =
      `${status.mod_io_files} file${status.mod_io_files === 1 ? "" : "s"} found in Paks/mod.io — leftover mod.io data often conflicts with Nexus mods and triggers Corrupted Data errors.`;
  }

  looseBanner.hidden = status.loose_paks_in_root.length === 0;
  if (status.loose_paks_in_root.length > 0) {
    const count = status.loose_paks_in_root.length;
    must<HTMLElement>("#ron-loose-text").textContent =
      `${count} user mod${count === 1 ? "" : "s"} sitting directly in Paks/ (${status.loose_paks_in_root.slice(0, 3).join(", ")}${count > 3 ? "…" : ""}). Move them into ~mods/ so Mod Manager can toggle and pack them safely.`;
  }
}

async function refreshLists() {
  const generation = ++listsGeneration;
  const jobs = await Promise.allSettled([
    invoke<ModRow[]>("list_mods"),
    invoke<string>("patch_status"),
    invoke<Settings>("get_settings"),
    invoke<boolean>("api_key_stored"),
    invoke<RonStatus>("ron_status"),
  ]);
  const mods = jobs[0].status === "fulfilled" ? jobs[0].value : undefined;
  const status = jobs[1].status === "fulfilled" ? jobs[1].value : undefined;
  const settings = jobs[2].status === "fulfilled" ? jobs[2].value : undefined;
  const stored = jobs[3].status === "fulfilled" ? jobs[3].value : undefined;
  const ron = jobs[4].status === "fulfilled" ? jobs[4].value : undefined;
  const selectedGame = settings?.active_game ?? currentGameId;
  const dirs = await invoke<string[]>("game_dirs", { gameId: selectedGame }).catch(() => undefined);
  if (generation !== listsGeneration) return;

  must<HTMLElement>("#mods-loading").hidden = true;

  if (dirs) {
    knownDirs = dirs;
    renderChoices(dirs, selectedGame);
  }
  if (settings) {
    knownSettings = settings;
    renderSettings(settings);
  }
  if (mods) {
    modsLoaded = true;
    currentMods = mods;
    renderMods(mods);
  } else if (settings || dirs) {
    renderFolderNotes();
  }
  renderStatsAndPatch(status);
  renderRonStatus(ron);

  if (stored !== undefined) {
    const chip = must<HTMLElement>("#key-state");
    chip.textContent = stored ? "Key stored" : "No key";
    chip.classList.toggle("is-ok", stored);
  }

  const failed = jobs.find((job) => job.status === "rejected");
  if (failed?.status === "rejected") {
    toast(message(failed.reason), "error");
  }
  void refreshIncoming();
}

async function readNotice() {
  try {
    const notice = await invoke<string | null>("download_link_notice");
    if (notice) showNotice(notice);
    else if (!must<HTMLElement>("#notice-text").textContent) {
      must<HTMLElement>("#link-state").textContent =
        "Mod Manager is ready to handle nxm:// Nexus download links.";
    }
  } catch (err) {
    must<HTMLElement>("#link-fault").textContent = message(err);
  }
}

function setAddMode(mode: "preset" | "custom") {
  document.querySelectorAll<HTMLButtonElement>("[data-add-mode]").forEach((btn) => {
    btn.classList.toggle("is-active", btn.dataset.addMode === mode);
  });
  must<HTMLElement>("#add-game-form").hidden = mode !== "preset";
  must<HTMLElement>("#custom-game-form").hidden = mode !== "custom";
}

function bind() {
  must<HTMLButtonElement>("#quick-add-game").addEventListener("click", () => openAddGameCard());

  const triggerEnablePatch = (faultEl: HTMLElement) => {
    const isDeadlock = currentGameId === "deadlock";
    void run(
      async () => {
        await invoke("enable_patch");
      },
      faultEl,
      isDeadlock ? "Deadlock gameinfo.gi patched." : "Darktide mod patch enabled.",
    );
  };

  must<HTMLButtonElement>("#enable-patch").addEventListener("click", () =>
    triggerEnablePatch(must("#mast-fault")),
  );
  must<HTMLButtonElement>("#deadlock-enable-patch").addEventListener("click", () =>
    triggerEnablePatch(must("#mods-fault")),
  );

  const triggerAutoFind = (faultEl: HTMLElement) => {
    void run(
      async () => {
        const found = await invoke<string[]>("auto_find_game", { gameId: currentGameId });
        if (found.length === 0) {
          throw new Error(`Could not find ${must<HTMLElement>("#game-title").textContent} in Steam.`);
        }
        knownDirs = found;
        renderChoices(found, currentGameId);
      },
      faultEl,
      "Steam folder located.",
    );
  };

  must<HTMLButtonElement>("#auto-find").addEventListener("click", () =>
    triggerAutoFind(must("#find-fault")),
  );
  must<HTMLButtonElement>("#onboard-auto").addEventListener("click", () =>
    triggerAutoFind(must("#mods-fault")),
  );

  const browseAndSaveActiveGame = () => {
    void selectDirectory("Choose game folder")
      .then((path) => {
        if (!path) return;
        void run(
          async () => {
            await invoke("set_game_dir", { path });
          },
          must("#find-fault"),
          "Game folder saved.",
        );
      })
      .catch((err: unknown) => toast(message(err), "error"));
  };

  must<HTMLButtonElement>("#manual-find").addEventListener("click", browseAndSaveActiveGame);
  must<HTMLButtonElement>("#onboard-browse").addEventListener("click", browseAndSaveActiveGame);

  must<HTMLButtonElement>("#open-mods-folder").addEventListener("click", () => {
    void invoke("open_mods_folder").catch((err: unknown) => toast(message(err), "error"));
  });

  must<HTMLButtonElement>("#clear-ron-modio").addEventListener("click", () => {
    void run(
      async () => {
        const removed = await invoke<number>("clear_ron_mod_io");
        toast(`Cleared ${removed} file${removed === 1 ? "" : "s"} from Paks/mod.io.`, "success");
      },
      must("#mods-fault"),
    );
  });

  must<HTMLButtonElement>("#migrate-ron-paks").addEventListener("click", () => {
    void run(
      async () => {
        const moved = await invoke<number>("migrate_ron_root_paks");
        toast(`Moved ${moved} mod${moved === 1 ? "" : "s"} into ~mods.`, "success");
      },
      must("#mods-fault"),
    );
  });

  must<HTMLInputElement>("#mod-search").addEventListener("input", (event) => {
    searchQuery = (event.target as HTMLInputElement).value;
    renderMods(currentMods);
  });

  document.querySelectorAll<HTMLButtonElement>(".filter-tab").forEach((tab) => {
    tab.addEventListener("click", () => {
      const f = tab.dataset.filter as typeof currentFilter | undefined;
      if (!f) return;
      currentFilter = f;
      document.querySelectorAll<HTMLButtonElement>(".filter-tab").forEach((b) => {
        b.classList.toggle("is-active", b === tab);
      });
      renderMods(currentMods);
    });
  });

  must<HTMLButtonElement>("#pack-select-enabled").addEventListener("click", () => {
    const names = currentMods.filter((m) => m.enabled).map((m) => m.name);
    if (names.length === 0) {
      toast("Enable at least one mod first.", "info");
      return;
    }
    void run(async () => {
      await invoke("set_pack", { names });
    }, must("#pack-fault"));
  });

  must<HTMLButtonElement>("#pack-clear").addEventListener("click", () => {
    void run(async () => {
      await invoke("set_pack", { names: [] });
      must<HTMLElement>("#pack-state").textContent = "";
    }, must("#pack-fault"));
  });

  must<HTMLButtonElement>("#share-pack").addEventListener("click", () => {
    void run(
      async () => {
        const saved = await invoke<string>("export_pack");
        must<HTMLElement>("#pack-state").textContent = `Pack exported: ${saved}`;
      },
      must("#pack-fault"),
      "Mod pack ZIP created in Downloads.",
    );
  });

  must<HTMLButtonElement>("#import-pack").addEventListener("click", () => {
    void (async () => {
      const path = await open({
        multiple: false,
        filters: [{ name: "Mod pack ZIP", extensions: ["zip"] }],
      });
      if (!path || Array.isArray(path)) return;
      void run(
        async () => {
          await invoke("import_pack", { path });
          must<HTMLElement>("#pack-state").textContent =
            "Pack staged in Incoming — click Install pack on the right.";
        },
        must("#pack-fault"),
        "Pack ready in Incoming.",
      );
    })().catch((err: unknown) => {
      must<HTMLElement>("#pack-fault").textContent = message(err);
    });
  });

  must<HTMLButtonElement>("#refresh-incoming").addEventListener("click", () => {
    const btn = must<HTMLButtonElement>("#refresh-incoming");
    btn.classList.remove("is-spinning");
    void btn.offsetWidth;
    btn.classList.add("is-spinning");
    void refreshIncoming();
  });

  must<HTMLButtonElement>("#launch-game").addEventListener("click", () => {
    pulseAsciiShockwave(1.5);
    void run(async () => {
      await invoke("launch_game");
    }, must("#mast-fault"));
  });

  document.querySelectorAll<HTMLButtonElement>("[data-theme-choice]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const next = btn.dataset.themeChoice === "ascii" ? "ascii" : "default";
      applyTheme(next, true);
    });
  });

  must<HTMLButtonElement>("#disable-patch").addEventListener("click", () => {
    const isDeadlock = currentGameId === "deadlock";
    void run(
      async () => {
        await invoke("disable_patch");
      },
      must("#disable-fault"),
      isDeadlock ? "Deadlock gameinfo.gi restored." : "Darktide mod patch disabled.",
    );
  });

  must<HTMLButtonElement>("#notice-confirm").addEventListener("click", () => {
    void run(
      async () => {
        await invoke("confirm_download_link");
        must<HTMLElement>("#notice").hidden = true;
        must<HTMLElement>("#notice-text").textContent = "";
        must<HTMLElement>("#link-state").textContent =
          "Mod Manager is registered for nxm:// Nexus links.";
      },
      must("#link-fault"),
      "Nexus link handler registered.",
    );
  });

  document.querySelectorAll<HTMLButtonElement>(".place").forEach((item) => {
    item.addEventListener("click", () => showPlace(item.dataset.place ?? ""));
  });

  document.querySelectorAll<HTMLButtonElement>("[data-add-mode]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const mode = btn.dataset.addMode === "custom" ? "custom" : "preset";
      setAddMode(mode);
    });
  });

  must<HTMLSelectElement>("#custom-format").addEventListener("change", (event) => {
    const fmt = (event.target as HTMLSelectElement).value;
    const modsDirInput = must<HTMLInputElement>("#custom-mods-dir");
    if (fmt === "unreal_pak" && (modsDirInput.value === "mods" || !modsDirInput.value.trim())) {
      modsDirInput.value = "Content/Paks/~mods";
    } else if (
      fmt === "folder_mods" &&
      (modsDirInput.value === "Content/Paks/~mods" || !modsDirInput.value.trim())
    ) {
      modsDirInput.value = "mods";
    }
  });

  must<HTMLFormElement>("#game-form").addEventListener("submit", (event) => {
    event.preventDefault();
    const path = must<HTMLInputElement>("#game-path").value;
    void run(
      async () => {
        await invoke("set_game_dir", { path });
        must<HTMLInputElement>("#game-path").value = "";
      },
      must("#game-fault"),
      "Game directory updated.",
    );
  });

  must<HTMLButtonElement>("#remove-active-game").addEventListener("click", () => {
    const id = currentGameId;
    void run(
      async () => {
        await invoke("remove_game", { gameId: id });
      },
      must("#game-fault"),
      "Game profile removed.",
    );
  });

  must<HTMLButtonElement>("#choose-game-folder").addEventListener("click", () => {
    void selectDirectory("Choose game folder")
      .then((path) => {
        if (path) must<HTMLInputElement>("#game-path").value = path;
      })
      .catch((err: unknown) => {
        must<HTMLElement>("#game-fault").textContent = message(err);
      });
  });

  must<HTMLFormElement>("#add-game-form").addEventListener("submit", (event) => {
    event.preventDefault();
    const gameId = must<HTMLSelectElement>("#add-game-id").value;
    const path = must<HTMLInputElement>("#add-game-path").value;
    void run(
      async () => {
        await invoke("add_game", { gameId, path });
        must<HTMLInputElement>("#add-game-path").value = "";
        showPlace("home");
      },
      must("#add-game-fault"),
      "Game profile added.",
    );
  });

  must<HTMLButtonElement>("#choose-add-game-folder").addEventListener("click", () => {
    void selectDirectory("Choose game folder")
      .then((path) => {
        if (path) must<HTMLInputElement>("#add-game-path").value = path;
      })
      .catch((err: unknown) => {
        must<HTMLElement>("#add-game-fault").textContent = message(err);
      });
  });

  must<HTMLButtonElement>("#find-new-game").addEventListener("click", () => {
    const gameId = must<HTMLSelectElement>("#add-game-id").value;
    const fault = must<HTMLElement>("#add-game-fault");
    fault.textContent = "";
    void (async () => {
      try {
        const found = await invoke<string[]>("auto_find_game", { gameId });
        if (found.length === 0) throw new Error("Could not find that game in Steam.");
        knownDirs = found;
        renderChoices(found, gameId);
        if (found.length === 1) {
          await refreshLists();
          showPlace("home");
          toast("Game added from Steam.", "success");
        }
      } catch (err) {
        fault.textContent = message(err);
      }
    })();
  });

  must<HTMLButtonElement>("#choose-custom-folder").addEventListener("click", () => {
    void selectDirectory("Choose custom game root folder")
      .then((path) => {
        if (path) must<HTMLInputElement>("#custom-path").value = path;
      })
      .catch((err: unknown) => {
        must<HTMLElement>("#custom-game-fault").textContent = message(err);
      });
  });

  must<HTMLFormElement>("#custom-game-form").addEventListener("submit", (event) => {
    event.preventDefault();
    const title = must<HTMLInputElement>("#custom-title").value;
    const format = must<HTMLSelectElement>("#custom-format").value as ModFormat;
    const path = must<HTMLInputElement>("#custom-path").value;
    const modsDir = must<HTMLInputElement>("#custom-mods-dir").value;
    const rawSteamId = must<HTMLInputElement>("#custom-steam-id").value.trim();
    const steamAppId = rawSteamId ? Number.parseInt(rawSteamId, 10) : null;
    const nexusDomain = must<HTMLInputElement>("#custom-nexus-domain").value.trim() || null;
    const steamDirName = must<HTMLInputElement>("#custom-steam-dir").value.trim() || null;
    const executable = must<HTMLInputElement>("#custom-exe").value.trim() || null;

    void run(
      async () => {
        await invoke("save_custom_game", {
          title,
          path,
          format,
          modsDir,
          steamAppId: Number.isFinite(steamAppId) ? steamAppId : null,
          steamDirName,
          nexusDomain,
          executable,
        });
        must<HTMLInputElement>("#custom-title").value = "";
        must<HTMLInputElement>("#custom-path").value = "";
        showPlace("home");
      },
      must("#custom-game-fault"),
      `Added ${title.trim() || "custom game"}.`,
    );
  });

  must<HTMLFormElement>("#downloads-form").addEventListener("submit", (event) => {
    event.preventDefault();
    const path = must<HTMLInputElement>("#downloads-path").value;
    void run(
      async () => {
        await invoke("set_downloads_dir", { path });
        must<HTMLInputElement>("#downloads-path").value = "";
      },
      must("#downloads-fault"),
      "Downloads folder saved.",
    );
  });

  must<HTMLButtonElement>("#choose-downloads-folder").addEventListener("click", () => {
    void selectDirectory("Choose Downloads folder")
      .then((path) => {
        if (path) must<HTMLInputElement>("#downloads-path").value = path;
      })
      .catch((err: unknown) => {
        must<HTMLElement>("#downloads-fault").textContent = message(err);
      });
  });

  must<HTMLFormElement>("#key-form").addEventListener("submit", (event) => {
    event.preventDefault();
    const key = must<HTMLInputElement>("#api-key").value;
    void run(
      async () => {
        await invoke("set_api_key", { key });
        must<HTMLInputElement>("#api-key").value = "";
      },
      must("#key-fault"),
      "Nexus API key saved.",
    );
  });

  must<HTMLAnchorElement>("#key-link").addEventListener("click", (event) => {
    event.preventDefault();
    void openUrl(KEY_PAGE).catch((err: unknown) => {
      must<HTMLElement>("#key-fault").textContent = message(err);
    });
  });

  const list = must<HTMLOListElement>("#mod-list");
  list.addEventListener("dragover", (event) => {
    if (!supportsLoadOrder() || !dragging) return;
    event.preventDefault();
  });
  list.addEventListener("drop", (event) => {
    if (!supportsLoadOrder()) return;
    event.preventDefault();
    const target = event.target;
    if (target instanceof Element && target.closest("li")) return;
    const from = event.dataTransfer?.getData("text/plain") || dragging;
    if (!from) return;
    const names = currentMods.map((row) => row.name).filter((name) => name !== from);
    names.push(from);
    void saveOrder(names, must("#mods-fault"));
  });

  window.addEventListener("resize", () => {
    syncRailPill("#game-tabs", "#game-rail-pill");
    syncRailPill(".places", "#nav-rail-pill");
  });

  let lastFocusRefresh = 0;
  window.addEventListener("focus", () => {
    if (writing || dragging) return;
    const now = performance.now();
    if (now - lastFocusRefresh < 4000) return;
    lastFocusRefresh = now;
    void refreshLists();
  });
}

function start() {
  applyTheme(currentTheme, false);
  bind();
  requestAnimationFrame(() => syncRailPill(".places", "#nav-rail-pill"));

  void listen<NxmTransferEvent>("nxm-transfer", (event) => {
    handleNxmTransfer(event.payload);
  }).catch(() => {});
  void listen<string>("download-link-notice", (event) => {
    if (event.payload) showNotice(event.payload);
  }).catch(() => {});
  void listen<string>("download-link-error", (event) => {
    toast(event.payload, "error");
  }).catch(() => {});
  void listen("incoming-changed", () => {
    void refreshIncoming();
  }).catch(() => {});

  void refreshLists()
    .catch((err: unknown) => toast(message(err), "error"))
    .finally(() => dismissStartupScreen());

  window.setTimeout(() => dismissStartupScreen(), 1300);
  void readNotice();
}

if (document.readyState === "loading") {
  document.addEventListener("DOMContentLoaded", start);
} else {
  start();
}
