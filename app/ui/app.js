"use strict";
const { invoke } = window.__TAURI__.core;
const win = window.__TAURI__.window.getCurrentWindow();
const $ = (id) => document.getElementById(id);
const NS = "http://www.w3.org/2000/svg";

/* Every string reaches the page as text, never as HTML: names come from files on disk. */
function el(tag, props, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(props || {})) {
    if (k.startsWith("on")) e.addEventListener(k.slice(2), v);
    else if (k === "class") e.className = v;
    else if (k.startsWith("aria-") || k === "title" || k === "role") e.setAttribute(k, v);
    else e[k] = v;
  }
  for (const c of kids.flat()) if (c != null && c !== false) e.append(c);
  return e;
}
function ic(name, cls = "", filled = false) {
  const [size, ...ds] = ICONS[name] || ICONS.info;
  const s = document.createElementNS(NS, "svg");
  s.setAttribute("viewBox", `0 0 ${size} ${size}`);
  s.setAttribute("shape-rendering", "geometricPrecision");
  s.setAttribute("class", "i " + (filled ? "filled " : "") + cls);
  s.setAttribute("aria-hidden", "true");
  for (const d of ds) { const p = document.createElementNS(NS, "path"); p.setAttribute("d", d); s.append(p); }
  return s;
}
const btn = (c, g, t, f, o = {}) => el("button", { class: c, onclick: f, ...o }, g && ic(g), t && el("span", {}, t));
const icon = (g, t, f) => btn("s", g, "", f, { title: t, "aria-label": t });
const path = (p) => el("span", { class: "sub path", title: p }, p);
const badge = (k, t) => el("span", { class: "badge " + k }, t);
const sw = (t, on, f, dis = false) => el("label", { class: "sw" }, el("input", { type: "checkbox", role: "switch", checked: on, disabled: dis, onchange: (e) => f(e.target.checked), "aria-label": t }));
const row = (g, t, d, ...c) => el("div", { class: "row item" }, typeof g === "string" ? ic(g, "ic") : g, el("div", { class: "grow" }, el("div", { class: "t1" }, t), d && el("div", { class: "sub" }, d)), ...c);
const group = (...k) => el("div", { class: "card group" }, ...k);
const empty = (g, t, s, ...k) => el("div", { class: "empty" }, ic(g), el("div", { class: "t1" }, t), el("div", { class: "sub" }, s), ...k);

let cleanInfo = null;
let S = null, page = "home", toastT, gamesList = null, tw = null, facts = null, evs = [], cats = [];
const open = new Set();
/* Expander that survives re-rendering. */
function exp(key, title, ...kids) {
  return el("details", { open: open.has(key), ontoggle: (e) => (e.target.open ? open.add(key) : open.delete(key)) },
    el("summary", {}, el("span", { class: "grow" }, title), ic("down", "chev")), el("div", { class: "body" }, ...kids));
}
function toast(t) {
  $("toast").textContent = t; $("toast").hidden = false;
  clearTimeout(toastT); toastT = setTimeout(() => ($("toast").hidden = true), 5000);
}
async function call(name, args, done) {
  try { const r = await invoke(name, args); if (done) toast(done); await refresh(true); return r; }
  catch (e) { toast(String(e)); await refresh(true); }
}
/* Safe choice focused; Esc means no. */
function ask(title, text, yes, danger) {
  return new Promise((ok) => {
    const d = $("dlg");
    d.querySelector("h3").textContent = title; d.querySelector("p").textContent = text;
    const no = btn("b", null, "إلغاء", () => d.close("no"));
    d.querySelector("footer").replaceChildren(btn(danger ? "p danger" : "p", null, yes, () => d.close("yes")), no);
    d.onclose = () => ok(d.returnValue === "yes");
    d.returnValue = ""; d.showModal(); no.focus();
  });
}

const pages = { home: ["الرئيسية", "home", home], games: ["الألعاب", "game", gamesPage], tune: ["التحسينات", "speed", tune], act: ["السجل", "record", activity], set: ["الإعدادات", "set", settings] };
function nav() {
  $("nav").replaceChildren(...Object.entries(pages).map(([k, [t, g]]) => {
    const on = k === page;
    return el("button", { class: k === "set" ? "push" : "", "aria-label": t, title: t, "aria-current": on ? "page" : "false", onclick: () => go(k) }, ic(g, "", on), el("span", {}, t),
      k === "games" && S && S.suggested.length > 0 && el("span", { class: "count" }, String(S.suggested.length)));
  }));
}
async function go(p) {
  page = p; await refresh(true);
  document.querySelector("main").scrollTop = 0;
  const e = $("page"); e.classList.remove("in"); void e.offsetWidth; e.classList.add("in");
}
let tele = null, advice = [], boostTools = null, hwProbe = null, helperSt = null, fanHeaders = [], clockConfirmLeft = 0, abResult = null, runApps = { apps: [], services: [], saved_inactive: [] }, appTab = "apps", appSearch = "";
const appIcons = new Map();
const boostModes = [
  ["default", "افتراضي", "تخفيف الخلفية + وضع ذكي"],
  ["max_close", "أقصى", "إغلاق الخلفية الآمن + أقصى أداء"],
  ["quiet", "هادئ", "تخفيف خفيف ومراوح هادئة"],
];
async function switchBoostMode(mode) {
  const labels = { default: "الوضع الافتراضي (تخفيف الخلفية)", max_close: "الوضع الأقصى (إغلاق تطبيقات الخلفية الآمنة)", quiet: "الوضع الهادئ" };
  await call("set_boost_mode", { mode }, `تم التبديل إلى: ${labels[mode] || mode}`);
}
function modeSegment(cur) {
  return el("div", { class: "seg", role: "group", "aria-label": "وضع الأداء" },
    ...boostModes.map(([id, short, tip]) =>
      el("button", {
        class: (cur === id ? "on " : "") + (id === "max_close" ? "max" : ""),
        title: tip,
        onclick: () => { if (cur !== id) switchBoostMode(id); },
      }, short)));
}
const base = (p) => p.split("\\").pop();
function updateCard() {
  const u = S.update;
  return el("div", { class: "card" }, row(ic("sync", "ic cacc", true), "يتوفر تحديث: Hush " + u.version, u.notes.split("\n")[0] || null,
    btn("p", "sync", "تحديث", async () => { if (await ask("تحديث Hush؟", "سيُغلق Hush ويعود بعد التثبيت.\n\n" + u.notes, "تحديث")) call("update_install"); }, { disabled: u.busy })), u.busy && el("div", { class: "prog" }));
}
function mins(since) {
  const m = Math.max(0, Math.floor((Date.now() / 1000 - (since || 0)) / 60));
  if (m < 1) return "بدأ للتو";
  if (m === 1) return "منذ دقيقة";
  if (m === 2) return "منذ دقيقتين";
  if (m <= 10) return `منذ ${m} دقائق`;
  return `منذ ${m} دقيقة`;
}
function hero() {
  const a = S.active;
  const curMode = S.settings.boost_mode || "default";
  const who = S.games.length ? S.games.map((g) => g.name).join("، ") : "تفعيل يدوي";
  const sub = a ? `${who} · ${mins(S.since)} · يمكنك تبديل الوضع مباشرة أثناء اللعب`
    : S.settings.auto ? "شغّل أي لعبة وسيبدأ وضع اللعب وحده، ثم يعيد كل شيء كما كان حين تخرج."
    : "التفعيل التلقائي مطفأ. فعّل وضع اللعب قبل أن تبدأ.";
  const b = a ? btn("b", "stop", "إيقاف", () => call("boost", { on: false }, "أعدنا كل شيء كما كان"))
    : btn("p", "flash", "تفعيل الآن", () => call("boost", { on: true }));
  return el("div", { class: "hero " + (a ? "on" : "") }, el("div", { class: "disc" }, ic(a ? "flash" : "game", "", true)),
    el("div", { class: "grow" }, el("h1", {}, a ? "وضع اللعب يعمل" : "جاهز للعب"), el("div", { class: "sub big" }, sub)),
    el("div", { class: "hero-acts" }, modeSegment(curMode), b));
}
const catName = { browsers: "المتصفحات", sync: "مزامنة الملفات", updaters: "المحدّثات وأدوات الخلفية", chat: "تطبيقات المراسلة", work: "تطبيقات العمل" };
const catIcon = { browsers: "globe", sync: "cloud", updaters: "sync", chat: "bell", work: "work" };
/* What holds the game back, measured every two seconds while playing. */
const limitText = {
  gpu: ["gpu", "warn", "كرت الشاشة هو الحد", "يعمل بكامل طاقته، والمعالج فيه مجال. لفريمات أكثر خفّف من إعدادات اللعبة: الدقة أو Render Resolution، الظلال، الجسيمات، والإضاءة."],
  cpu: ["speed", "warn", "المعالج هو الحد", "أنشط نواة شبه ممتلئة. Hush يخفف برامج الخلفية؛ ومن اللعبة خفّف ما يعتمد على المعالج: مدى الرؤية، الحشود، والفيزياء."],
  vram: ["gpu", "warn", "ذاكرة كرت الشاشة ممتلئة", "قد تسبب تقطيعاً مفاجئاً. خفّف جودة الخامات (Texture Resolution) أو الدقة."],
  ram: ["gauge", "warn", "ذاكرة الجهاز ممتلئة", "أغلق البرامج الثقيلة قبل اللعب."],
  throttle: ["speed", "bad", "المعالج يسخن أو مقيّد بالطاقة", "يعمل أبطأ من سرعته الأساسية وهو مشغول، وهذا سبب شائع لهبوط الفريمات المفاجئ. نظّف المراوح وفتحات التهوية، وفي اللابتوب وصّل الشاحن."],
  none: ["ok", "ok", "توازن جيد", "الكرت مشغول بشكل صحي ولا شيء ممتلئ. لو صار فوق 90% وقت الاشتباك، خفّف المؤثرات مثل الجسيمات والظلال."],
  headroom: ["sparkle", "ok", "عندك مجال لجودة أعلى", "الكرت يعمل بأقل من طاقته والمعالج مرتاح. ارفع أولاً ما يحسّن الصورة مثل Render Resolution أو جودة الخامات، وأبقِ الكرت تحت 85% وقت الاشتباك حتى لا تطيح الفريمات. ولو الفريمات منخفضة رغم هذا، فاللعبة غالباً تحدّها: راجع Framerate Limit."],
  idle: ["info", "", "اللعبة لا ترسم الآن", "مصغّرة أو في شاشة تحميل. نكمل القياس حين ترجع لها."],
};
const gb = (b) => (b / 1073741824).toFixed(1);
function meter(t, pct, txt) {
  return el("div", { class: "meter" + (pct >= 90 ? " hot" : "") },
    el("div", { class: "row tight" }, el("span", { class: "grow sub" }, t), el("span", { class: "t1" }, txt)),
    el("div", { class: "bar" }, el("span", { style: "width:" + Math.max(2, Math.min(100, pct)).toFixed(0) + "%" })));
}
function perfCard() {
  const p = S.perf;
  if (!p) return el("div", { class: "card", id: "perf" }, row("gauge", "نقيس أداء جهازك أثناء اللعب…", "تظهر النتيجة بعد ثوانٍ."), el("div", { class: "prog" }));
  const [g, k, t, d] = limitText[p.limit] || limitText.none;
  const vramPct = p.vram_total ? (p.vram_game / p.vram_total) * 100 : 0;
  return el("div", { class: "card group", id: "perf" },
    row(ic(g, "ic " + (k === "bad" ? "cbad" : k === "warn" ? "cwarn" : k === "ok" ? "cok" : "cdim"), true), t, d),
    el("div", { class: "meters" },
      meter("كرت الشاشة", p.gpu_all, p.gpu_all.toFixed(0) + "%"),
      meter("أنشط نواة", p.core_max, p.core_max.toFixed(0) + "%"),
      p.vram_total > 0 && meter("ذاكرة الكرت", vramPct, gb(p.vram_game) + " / " + gb(p.vram_total) + " GB"),
      meter("ذاكرة الجهاز", p.ram, p.ram + "%"),
      p.cpu_speed > 0 && meter("سرعة المعالج من الأساسية", Math.min(100, p.cpu_speed), p.cpu_speed.toFixed(0) + "%")),
    p.top.length > 0 && el("div", { class: "item sub" }, "أكثر برامج الخلفية استهلاكاً للمعالج: ", ...p.top.map(([n, v]) => {
      const exe = n.toLowerCase() + ".exe", on = S.settings.extra.includes(exe);
      return el("span", { class: "chip", style: "margin-inline-start:4px" }, n + " " + v + "%",
        !on && el("button", { class: "chipbtn", title: "خفّفه أثناء اللعب من الآن", onclick: () => call("save_settings", { value: { ...S.settings, extra: [...S.settings.extra, exe] }, autostart: S.autostart }, "سيُخفَّف " + n + " أثناء اللعب. يُطبّق خلال ثوانٍ.") }, "خفّفه"));
    })));
}
window.__TAURI__.event.listen("perf", (e) => {
  if (!S) return;
  S.perf = e.payload;
  const old = $("perf");
  if (old && S.active && page === "home") old.replaceWith(perfCard());
});

function live() {
  const n = S.eased.reduce((a, x) => a + x.count, 0);
  const closed = S.closed || [];
  return [el("h2", {}, "ما الذي يحدّ الأداء"), perfCard(), el("h2", {}, "ما يفعله Hush الآن"), group(
    row("power", "وضع الطاقة", S.power ? "على «الأداء الأفضل» حتى تنتهي الجلسة." : !S.settings.power ? "مطفأ من الإعدادات." : "لم يحتج تغييراً: خطتك عالية أصلاً، أو الجهاز على البطارية.", badge(S.power ? "ok" : "", S.power ? "مرفوع" : "كما هو")),
    closed.length > 0 && row("flash", "تطبيقات أُغلقت بأمان (الوضع الأقصى)", `${closed.length} تطبيقاً أُغلق لتحرير الرام والمعالج بالكامل مع إبقاء برامجك المختارة مفتوحة.`, badge("ok", String(closed.length))),
    row("leaf", "تطبيقات الخلفية المخففة", n ? `${n} عملية بأولوية أقل للمعالج والقرص والذاكرة وبوضع توفير الطاقة.` : S.settings.boost_mode === "max_close" ? "الوضع الأقصى نشط — يُغلق التطبيقات غير المختارة بدلاً من تخفيفها." : S.settings.throttle ? "لا توجد تطبيقات خلفية من القائمة تعمل الآن." : "التخفيف مطفأ من الإعدادات.", badge(n ? "ok" : "", n ? String(n) : "0"))),
    closed.length > 0 && el("div", { class: "card only tightcard" }, exp("closed", "التطبيقات المغلقة في هذه الجلسة",
      el("div", { class: "chips" }, ...closed.map((x) => el("span", { class: "chip" }, x))))),
    S.eased.length > 0 && el("div", { class: "card only tightcard" }, exp("eased", "التطبيقات المخففة",
      el("div", { class: "chips" }, ...S.eased.map((x) => el("span", { class: "chip" }, x.count > 1 ? `${x.name} ×${x.count}` : x.name)))))];
}
function plan() {
  const s = S.settings, onoff = (v) => badge(v ? "ok" : "", v ? "مفعّل" : "مطفأ");
  const list = s.cats.map((c) => catName[c]).filter(Boolean).join("، ") || "لا شيء";
  return [el("h2", {}, "عند تشغيل لعبة"), group(
    row("game", "يبدأ وحده", "نعرف ألعاب Steam وEpic وGOG وXbox وEA وUbisoft وBattle.net وRiot، وما تضيفه أنت.", onoff(s.auto)),
    row("power", "يرفع وضع الطاقة", s.battery ? "حتى على البطارية." : "على الشاحن فقط.", onoff(s.power)),
    row("leaf", "يخفف تطبيقات الخلفية", list, onoff(s.throttle)),
    row("undo", "يعيد كل شيء بعد الخروج", "حتى لو أُغلق Hush أو انطفأ الجهاز فجأة.", onoff(true)))];
}
function suggestions() {
  return S.suggested.map((x) => el("div", { class: "card" }, row("sparkle", `هل ${x.name} لعبة؟`, null,
    btn("p", null, "نعم، أضفها", () => call("suggestion", { path: x.path, accept: true }, "أُضيفت. سيعمل وضع اللعب معها تلقائياً.")),
    icon("close", "ليست لعبة", () => call("suggestion", { path: x.path, accept: false }))), el("div", { style: "padding-inline-start:36px" }, path(x.path))));
}
function checks() {
  if (!facts) return [];
  const out = [];
  for (const d of facts.displays) {
    const n = facts.displays.length > 1 ? ` (${d.width}×${d.height})` : "";
    if (d.max_hz > d.hz) out.push(["warn", "monitor", `الشاشة على ${d.hz}Hz وهي تدعم ${d.max_hz}Hz${n}`, "ارفع معدل التحديث من الإعدادات: حركة أنعم فوراً وبلا أي كلفة على الأداء.", ["فتح إعدادات الشاشة", () => call("open_page", { id: "display" })]]);
    else out.push(["ok", "monitor", `الشاشة على أعلى تردد تدعمه: ${d.hz}Hz${n}`, null]);
  }
  if (!facts.game_mode) out.push(["warn", "game", "وضع اللعب في Windows مطفأ", "يعطي الأولوية للعبة ويؤجل أعمال الخلفية.", ["تفعيل", () => call("tweak_set", { id: "game_mode", on: true }, "فُعّل وضع اللعب في Windows")]]);
  else out.push(["ok", "game", "وضع اللعب في Windows مفعّل", null]);
  if (facts.bg_record) out.push(["warn", "record", "Game Bar يسجّل اللعب في الخلفية باستمرار", "يستهلك من كرت الشاشة والقرص طوال الوقت. يبقى التصوير اليدوي يعمل بعد إيقافه.", ["إيقاف", () => call("tweak_set", { id: "no_bg_record", on: true }, "أُوقف التسجيل في الخلفية")]]);
  if (facts.battery && !facts.ac) out.push(["warn", "battery", "الجهاز على البطارية", "أغلب اللابتوبات تخفض أداء المعالج والكرت بشدة على البطارية. وصّل الشاحن للعب.", null]);
  if (facts.plan === "saver") out.push(["warn", "power", "خطة الطاقة على «توفير الطاقة»", "Hush يرفعها أثناء اللعب، لكنها تبطئ الجهاز في باقي الوقت.", ["إعدادات الطاقة", () => call("open_page", { id: "power" })]]);
  else if (facts.plan === "high" || facts.plan === "ultimate") out.push(["ok", "power", "خطة الطاقة عالية الأداء", "تركناها كما اخترتها.", null]);
  if (facts.hags === false) out.push(["info", "gpu", "جدولة كرت الشاشة (HAGS) مطفأة", "تفيد بعض الألعاب وتلزم لميزة توليد الإطارات (Frame Generation). جرّبها، وتحتاج إعادة تشغيل.", ["فتح الإعدادات", () => call("open_page", { id: "graphics" })]]);
  else if (facts.hags) out.push(["ok", "gpu", "جدولة كرت الشاشة (HAGS) مفعّلة", null]);
  if (facts.hvci) out.push(["info", "shield", "حماية الذاكرة (Memory Integrity) مفعّلة", "قد تكلّف بضعة بالمئة من الأداء، لكن Valorant وFACEIT وغيرها تشترطها. لا ننصح بإطفائها، ولن يطفئها Hush.", null]);
  if (facts.ram_load >= 85) out.push(["warn", "gauge", `الذاكرة ممتلئة ${facts.ram_load}%`, `من أصل ${facts.ram_gb} GB. أغلق ما لا تحتاجه قبل اللعب.`, null]);
  else out.push(["ok", "gauge", `الذاكرة ${facts.ram_gb} GB · مستخدم ${facts.ram_load}%`, null]);
  if (facts.disk_free_pct < 10) out.push(["warn", "storage", `قرص النظام شبه ممتلئ (${facts.disk_free_gb} GB متاحة)`, "امتلاء القرص يبطئ Windows والتحديثات وملفات الكاش للألعاب.", ["فتح التخزين", () => call("open_page", { id: "storage" })]]);
  return out;
}
const lvl = (k) => k === "warn" ? "cwarn" : k === "ok" ? "cok" : "cdim";
const checkRow = ([k, g, t, d, a]) => row(ic(g, "ic " + lvl(k), k !== "info"), t, d, k === "warn" && !a && badge("warn", "تنبيه"), a && btn(k === "warn" ? "p" : "b", null, a[0], a[1]));
function tempState(c, warnAt, hotAt) {
  if (c == null) return ["", "غير متاح", ""];
  if (c >= hotAt) return ["bad", `${Math.round(c)}°C · حار`, "hot"];
  if (c >= warnAt) return ["warn", `${Math.round(c)}°C · دافئ`, "warm"];
  if (c <= 55) return ["ok", `${Math.round(c)}°C · بارد`, ""];
  return ["ok", `${Math.round(c)}°C · طبيعي`, ""];
}
function coolingBadgeKind(c) {
  if (c === "excellent" || c === "good") return "ok";
  if (c === "limited") return "warn";
  if (c === "overheating") return "bad";
  return "";
}
const modeLabel = { auto: "تلقائي ذكي", max_safe: "أقصى أداء آمن", quiet: "هادئ" };

function hwBar(pct) {
  return el("div", { class: "bar" }, el("span", { style: "width:" + Math.max(2, Math.min(100, pct || 0)).toFixed(0) + "%" }));
}

function hardwareDashboard() {
  if (!tele) return el("div", { id: "hw-dash" });
  const hw = tele.hardware, s = tele.sensors, b = tele.bench, ap = tele.autopilot;
  const [cpuBk, cpuTempTxt, cpuCls] = tempState(s.cpu.temp_c, 78, 86);
  const [gpuBk, gpuTempTxt, gpuCls] = tempState(s.gpu.temp_c, 74, 83);
  const cpuClock = s.cpu.clock_mhz ? `${(s.cpu.clock_mhz / 1000).toFixed(2)} GHz` : null;
  const gpuVram = s.gpu.vram_used_mb != null && s.gpu.vram_total_mb != null
    ? `VRAM ${(s.gpu.vram_used_mb / 1024).toFixed(1)} / ${(s.gpu.vram_total_mb / 1024).toFixed(0)} GB` : null;

  const cpuCard = el("div", { class: "hwcard " + cpuCls },
    el("div", { class: "hwtop" }, ic("gauge", "ic cdim"), el("div", { class: "hwname", title: hw.cpu_name || "المعالج" }, hw.cpu_name || "المعالج"), badge(cpuBk, cpuTempTxt)),
    el("div", { class: "hwbig" }, el("span", { class: "sub" }, "الاستهلاك"), el("span", { class: "hwval" }, `${Math.round(s.cpu.usage_pct)}%`)),
    hwBar(s.cpu.usage_pct),
    el("div", { class: "hwmeta" },
      el("span", {}, `أنشط نواة: ${Math.round(s.cpu.core_max_pct)}%`),
      cpuClock && el("span", {}, `التردد: ${cpuClock}`),
      s.cpu.power_w != null && el("span", {}, `الطاقة: ${s.cpu.power_w.toFixed(0)}W`)));

  const gpuLoad = s.gpu.usage_pct ?? 0;
  const gpuCard = el("div", { class: "hwcard " + gpuCls },
    el("div", { class: "hwtop" }, ic("gpu", "ic cdim"), el("div", { class: "hwname", title: s.gpu.name || hw.gpu_name || "كرت الشاشة" }, s.gpu.name || hw.gpu_name || "كرت الشاشة"), badge(gpuBk, gpuTempTxt)),
    el("div", { class: "hwbig" }, el("span", { class: "sub" }, "الضغط"), el("span", { class: "hwval" }, s.gpu.usage_pct != null ? `${s.gpu.usage_pct}%` : "—")),
    hwBar(gpuLoad),
    el("div", { class: "hwmeta" },
      gpuVram && el("span", {}, gpuVram),
      s.gpu.power_w != null && el("span", {}, `الطاقة: ${s.gpu.power_w.toFixed(0)}W`),
      s.gpu.fan_pct != null && el("span", {}, `المروحة: ${s.gpu.fan_pct}%`),
      s.gpu.core_clock_mhz != null && el("span", {}, `${s.gpu.core_clock_mhz} MHz`)));

  const ramCard = el("div", { class: "hwcard " + (s.ram.load_pct >= 88 ? "hot" : s.ram.load_pct >= 75 ? "warm" : "") },
    el("div", { class: "hwtop" }, ic("storage", "ic cdim"), el("div", { class: "hwname" }, "الذاكرة والتخزين"), badge(s.ram.load_pct >= 85 ? "warn" : "ok", `${s.ram.load_pct}%`)),
    el("div", { class: "hwbig" }, el("span", { class: "sub" }, "RAM المستخدمة"), el("span", { class: "hwval" }, `${(s.ram.used_mb / 1024).toFixed(1)} / ${(s.ram.total_mb / 1024).toFixed(0)} GB`)),
    hwBar(s.ram.load_pct),
    el("div", { class: "hwmeta" },
      el("span", {}, `نشاط القرص: ${Math.round(s.disk.busy_pct)}%`),
      el("span", {}, `السرعة: ${s.disk.throughput_mb_s.toFixed(1)} MB/s`)));

  const apCard = el("div", { class: "hwcard" },
    el("div", { class: "hwtop" }, ic("sparkle", "ic cdim"), el("div", { class: "hwname" }, `الوضع الذكي · ${modeLabel[ap.mode] || "تلقائي ذكي"}`), badge(coolingBadgeKind(ap.cooling), ap.cooling_label)),
    el("div", { class: "t1", style: "font-weight:600;font-size:13px" }, ap.tier_label),
    el("div", { class: "sub" }, ap.reason),
    el("div", { class: "hwmeta" },
      tele.helper_connected ? el("span", { class: "cok" }, "التحكم المباشر بالعتاد متصل") : el("span", {}, "تحكم النظام فقط (يمكنك تفعيل تحكم الكرت من التحسينات)"),
      b && b.stats && el("span", {}, `FPS ${b.stats.avg_fps.toFixed(0)} · 1% Low ${b.stats.low_1_pct_fps.toFixed(0)}`)));

  const extra = [];
  if (b && b.stats) {
    const st = b.stats;
    extra.push(el("div", { class: "card" },
      row(ic("game", "ic cdim"),
        `قياس الإطارات المباشر (مدمج): ${st.avg_fps.toFixed(0)} FPS`,
        `1% Low: ${st.low_1_pct_fps.toFixed(0)} FPS · زمن الإطار: ${st.avg_frametime_ms.toFixed(1)} ms · بدون حقن`,
        badge("ok", "يعمل تلقائياً"))));
  } else if (S.active && b && b.state === "needs_admin") {
    extra.push(el("div", { class: "card" },
      row(ic("game", "ic cdim"),
        "قياس الإطارات المدمج (FPS و 1% Low)",
        "فعّل التحكم التلقائي مرة واحدة ليعمل قياس الفريمات المدمج تلقائياً لجميع ألعابك بدون أي برامج خارجية.",
        btn("b", "power", "تفعيل الآن", async () => {
          try { await invoke("hw_helper_start"); toast("تم طلب الموافقة لتفعيل القياس والتحكم التلقائي…"); }
          catch (e) { toast(String(e)); }
        }))));
  }
  if (tele.fps_compare) {
    const fc = tele.fps_compare;
    const beforeTxt = fc.before_fps != null
      ? `قبل: ${fc.before_fps.toFixed(0)} FPS${fc.before_low1 != null ? ` (1% Low: ${fc.before_low1.toFixed(0)})` : ""}  ←  بعد: ${fc.after_fps.toFixed(0)} FPS${fc.after_low1 != null ? ` (1% Low: ${fc.after_low1.toFixed(0)})` : ""}`
      : `آخر جلسة مسجّلة: متوسط ${fc.after_fps.toFixed(0)} FPS${fc.after_low1 != null ? ` · 1% Low: ${fc.after_low1.toFixed(0)} FPS` : ""} (ستظهر المقارنة تلقائياً في الجلسة القادمة)`;
    const dBadge = fc.delta_pct != null
      ? badge(fc.delta_pct >= 2 ? "ok" : fc.delta_pct <= -2 ? "warn" : "", `${fc.delta_pct >= 0 ? "+" : ""}${fc.delta_pct.toFixed(1)}%`)
      : badge("", "مرجع أولي");
    extra.push(el("div", { class: "card" },
      row(ic("speed", "ic cdim"), `أداء فريماتك (قبل وبعد) · ${fc.game_name}`, beforeTxt, dBadge)));
  }
  if (tele.conflicts.length > 0) {
    extra.push(el("div", { class: "card" }, row(ic("warn", "ic cwarn", true), "تعمل أداة ضبط أخرى حالياً", tele.conflicts.map((c) => c.name).join("، ") + " — ننبّهك لمنع تضارب التحكم بالكرت.")));
  }
  return el("div", { id: "hw-dash" },
    el("div", { class: "row tight", style: "justify-content:space-between; margin:16px 0 8px" },
      el("h2", { style: "margin:0" }, "جهازك الآن"),
      el("div", { class: "row tight", style: "gap:6px" },
        btn("b", "speed", "تغيير الوضع", () => go("tune")),
        btn("b", "undo", "أرجع كل شيء", async () => {
          if (await ask("إرجاع كل شيء؟", "سيُوقف وضع اللعب وتُعاد إعدادات الطاقة والكرت والمراوح والتحسينات إلى وضعها الأصلي.", "أرجع كل شيء")) {
            await call("revert_all", {}, "تم إرجاع كل الإعدادات إلى وضعها الأصلي");
          }
        }))),
    el("div", { class: "hwgrid" }, cpuCard, gpuCard, ramCard, apCard),
    ...extra);
}
function home() {
  const warns = checks().filter((c) => c[0] === "warn");
  return [S.update && updateCard(), hero(), ...suggestions(),
    hardwareDashboard(),
    !S.autostart && el("div", { class: "card" }, row("power", "شغّل التطبيق مع Windows", "حتى يكتشف ألعابك دون أن تفتحه. يعمل بهدوء وبلا صلاحيات مسؤول.", btn("p", null, "تفعيل", () => call("save_settings", { value: S.settings, autostart: true }, "سيبدأ مع Windows")))),
    ...(S.active ? live() : plan()),
    advice.length > 0 && el("div", { class: "card only", style: "margin-top:12px" }, exp("advisor", "نصائح لرفع الإطارات داخل اللعبة (بدون تعديل ملفاتك)",
      ...advice.map((a) => row(ic("gpu", "ic cacc", true), a.title, a.detail, badge("ok", a.impact))))),
    warns.length > 0 && el("h2", {}, "يستحق النظر"), ...warns.slice(0, 3).map((c) => el("div", { class: "card group" }, checkRow(c))),
    warns.length > 3 && el("div", { class: "foot" }, btn("b", null, "كل الملاحظات", () => go("tune"))),
    el("div", { class: "card only" }, exp("safe", "كيف يحمي Hush حسابك من Anti-cheat؟",
      row(ic("ok", "ic cok", true), "لا يلمس اللعبة أبداً", "لا يفتح عملية اللعبة ولا يقرأ ذاكرتها ولا يحقن فيها شيئاً. يعرف أنها تعمل من قائمة العمليات فقط."),
      row(ic("ok", "ic cok", true), "لا يقترب من Anti-cheat والمشغّلات", "EAC وBattlEye وVanguard وFACEIT وSteam وDiscord وبرامج الصوت والكرت في قائمة محمية."),
      row(ic("ok", "ic cok", true), "رجوع تلقائي كامل", "أي تعديل للطاقة أو الكرت أو المراوح يعود تلقائياً فور إغلاق اللعبة أو ارتفاع الحرارة أو نوم الجهاز."),
      row(ic("warn", "ic cwarn", true), "لا أحد يقدر يضمن 100%", "قواعد أنظمة Anti-cheat سرية وتتغير. صممنا Hush ليبقى بعيداً عن كل ما يشبه الغش.")))];
}

/* ---------- games ---------- */
const srcName = { steam: "Steam", epic: "Epic Games", gog: "GOG", xbox: "Xbox", "battle.net": "Battle.net", riot: "Riot Games", ea: "EA", ubisoft: "Ubisoft", rockstar: "Rockstar", custom: "أضفتها بنفسك", folder: "مجلد ألعاب" };
const arts = new Map();
/* Cover or icon, fetched once per game and kept for the session. */
function cover(g) {
  const pic = el("div", { class: "pic" });
  const box = el("div", { class: "cover" }, pic);
  const fill = (art) => {
    const first = g.name.trim().charAt(0).toUpperCase() || "?";
    if (!art || !art.url) return pic.replaceChildren(el("span", { class: "ph" }, first));
    if (art.is_cover) return pic.replaceChildren(el("img", { class: "full", src: art.url, alt: "" }));
    pic.replaceChildren(el("img", { class: "bg", src: art.url, alt: "" }), el("img", { class: "icon", src: art.url, alt: "" }));
  };
  if (arts.has(g.id)) fill(arts.get(g.id));
  else { invoke("game_art", { id: g.id }).catch(() => null).then((a) => { arts.set(g.id, a || null); fill(a); }); }
  if (g.running || g.starting) box.append(el("span", { class: "state badge " + (g.running ? "ok" : "") }, g.running ? "تعمل الآن" : "يبدأ…"));
  return box;
}
async function play(g, mode) {
  try { await invoke("game_play", { id: g.id, mode: mode || S.settings.boost_mode || "default" }); toast("شغّلنا " + g.name + " وفعّلنا وضع اللعب."); }
  catch (e) { toast(String(e)); }
  refresh();
}
/* Fluent menu flyout; closes on outside click, Esc, scroll or blur. */
let menuEl = null;
function closeMenu() { if (menuEl) { menuEl.remove(); menuEl = null; } }
function menu(anchor, header, items) {
  closeMenu();
  const m = el("div", { class: "menu", role: "menu" }, header, el("div", { class: "sep" }),
    ...items.filter(Boolean).map(([g, t, f, danger]) => el("button", { class: "mi" + (danger ? " danger" : ""), role: "menuitem", onclick: () => { closeMenu(); f(); } }, ic(g), el("span", {}, t))));
  document.body.append(m);
  const r = anchor.getBoundingClientRect(), mw = m.offsetWidth, mh = m.offsetHeight;
  const x = Math.min(Math.max(8, r.right - mw), innerWidth - mw - 8);
  const y = r.bottom + 4 + mh > innerHeight - 8 ? r.top - mh - 4 : r.bottom + 4;
  m.style.left = x + "px"; m.style.top = Math.max(8, y) + "px";
  menuEl = m;
  m.querySelector(".mi").focus();
}
document.addEventListener("pointerdown", (e) => { if (menuEl && !menuEl.contains(e.target)) closeMenu(); }, true);
document.addEventListener("keydown", (e) => { if (e.key === "Escape") closeMenu(); });
document.querySelector("main").addEventListener("scroll", closeMenu);
window.addEventListener("blur", closeMenu);

async function openProfileDialog(g) {
  let p;
  try { p = await invoke("game_profile_get", { exe: g.path }); }
  catch (e) { toast(String(e)); return; }
  const dlg = el("dialog", { class: "profile-dlg" });
  const sel = (opts, val, disabled = false) => el("select", { disabled },
    ...opts.map(([v, t]) => { const o = el("option", { value: v }, t); if (String(v) === String(val)) o.selected = true; return o; }));

  const sPower = sel([["high_performance", "أداء عالٍ أثناء اللعب"], ["overlay_best", "تحسين Windows التلقائي"], ["none", "بدون تغيير"]], p.power);
  const sPrio = sel([["default", "افتراضي"], ["above_normal", "أعلى من العادي"], ["high", "عالية (High)"]], p.priority, p.monitor_only);
  const sGpu = sel([["stock", "تلقائي (حسب الوضع الذكي)"], ["quiet", "هادئ"], ["balanced", "متوازن"], ["max_perf", "أقصى طاقة مصنعية"]], p.gpu_mode || "stock", p.monitor_only);
  let throttleBg = p.throttle_bg !== false;
  const r = p.last_report;
  const repLine = r ? [
    `المدة ${Math.round((r.duration_s || 0) / 60)} د`,
    r.avg_fps != null && `متوسط ${r.avg_fps.toFixed(0)} FPS`,
    r.low_1_pct_fps != null && `1% Low: ${r.low_1_pct_fps.toFixed(0)}`,
    r.max_gpu_temp_c != null && `أعلى حرارة كرت ${r.max_gpu_temp_c}°C`,
  ].filter(Boolean).join(" · ") : null;

  const prow = (gIc, title, desc, ctl) => el("div", { class: "prow" },
    el("div", { class: "plabel" }, ic(gIc), el("div", { class: "grow" }, el("div", { class: "t1" }, title), desc && el("div", { class: "sub" }, desc))),
    el("div", { class: "pctl" }, ctl));

  dlg.append(
    el("div", { class: "pdlg-head" },
      el("div", { class: "grow" },
        el("h3", { dir: "auto" }, "بروفايل اللعبة: " + g.name),
        repLine ? el("div", { class: "sub" }, "آخر جلسة: " + repLine) : el("div", { class: "sub" }, "تُطبّق هذه الإعدادات تلقائياً عند تشغيل هذه اللعبة فقط.")),
      icon("close", "إغلاق", () => { dlg.close(); dlg.remove(); })),
    el("div", { class: "pdlg-body" },
      p.monitor_only && el("div", { class: "card", style: "margin:0;border-color:var(--warn)" },
        row(ic("shield", "ic cwarn", true), "حماية Anti-Cheat مفعّلة لهذه اللعبة", "تم إغلاق تعديلات الأولوية وكرت الشاشة تلقائياً لحماية حسابك.")),
      el("div", { class: "card group", style: "margin:0" },
        prow("power", "خطة الطاقة أثناء اللعب", "تعود تلقائياً بعد إغلاق اللعبة", sPower),
        prow("gauge", "أولوية اللعبة", p.monitor_only ? "مغلقة تلقائياً لحماية Anti-Cheat" : "للألعاب الأوفلاين فقط", sPrio),
        prow("leaf", "تخفيف أو إغلاق الخلفية", "يعمل حسب الوضع المختار (افتراضي / أقصى / هادئ)", sw("تخفيف الخلفية", throttleBg, (v) => { throttleBg = v; })),
        prow("gpu", "وضع كرت الشاشة المدمج", "يعمل مباشرة عبر Hush ضمن حدود المصنع فقط", sGpu))),
    el("div", { class: "pdlg-foot" },
      btn("b", null, "إلغاء", () => { dlg.close(); dlg.remove(); }),
      btn("p", "ok", "حفظ البروفايل", async () => {
        const next = {
          monitor_only: p.monitor_only,
          priority: sPrio.value,
          power: sPower.value,
          throttle_bg: throttleBg,
          gpu_profile: null,
          afterburner_restore_slot: 1,
          gpu_mode: sGpu.value,
          fan_profile: null,
          last_report: p.last_report || null,
        };
        try {
          await invoke("game_profile_set", { exe: g.path, profile: next });
          toast("حُفظ بروفايل " + g.name);
          dlg.close(); dlg.remove();
        } catch (e) { toast(String(e)); }
      })),
  );
  document.body.append(dlg);
  dlg.showModal();
}

function gameMenu(g, anchor) {
  const where = srcName[g.source] || "مجلد ألعاب";
  menu(anchor, el("div", { class: "mh" }, el("div", { class: "t1", dir: "auto" }, g.name), el("div", { class: "sub" }, where), el("span", { class: "sub path", title: g.path }, g.path)), [
    ["set", "بروفايل وإعدادات اللعبة", () => openProfileDialog(g)],
    ["file", "تغيير صورة الغلاف…", async () => { if (await call("game_set_art", { id: g.id })) { arts.delete(g.id); toast("تم تحديث غلاف " + g.name); refresh(false); } }],
    ["open", "فتح مجلد اللعبة", () => call("game_reveal", { id: g.id })],
    !g.custom && ["eyeoff", "إخفاء من القائمة", () => call("game_hide", { id: g.id, hidden: true }, "أُخفيت " + g.name + ". لن يتفعّل وضع اللعب معها تلقائياً.")],
    g.custom && ["del", "إزالة من القائمة", async () => { if (await ask("إزالة اللعبة؟", g.name + "\nتُزال من القائمة فقط، ولا يُحذف شيء من جهازك.", "إزالة")) call("game_remove", { path: g.id }); }, true],
  ]);
}
const gameModeChoice = new Map();
function openModeMenu(g, anchor, onPick) {
  closeMenu();
  const cur = gameModeChoice.get(g.id) || S.settings.boost_mode || "default";
  const choices = [
    ["default", "sparkle", "الوضع الافتراضي", "تخفيف برامج الخلفية دون إغلاقها + مراقبة ذكية"],
    ["max_close", "flash", "الوضع الأقصى", "إغلاق تطبيقات الخلفية الآمنة (ما عدا برامجك المختارة)"],
    ["quiet", "leaf", "الوضع الهادئ", "تخفيف خفيف مع إبقاء المراوح هادئة"],
  ];
  const m = el("div", { class: "menu", role: "menu" },
    el("div", { class: "mh" }, el("div", { class: "t1" }, "وضع التشغيل"), el("div", { class: "sub" }, "يمكنك تغييره حتى أثناء اللعب")),
    el("div", { class: "sep" }),
    ...choices.map(([id, gIc, title, desc]) =>
      el("button", {
        class: "mi mchoice" + (cur === id ? " on" : ""),
        role: "menuitem",
        onclick: () => {
          closeMenu();
          gameModeChoice.set(g.id, id);
          onPick(id);
          if (g.running) switchBoostMode(id);
        },
      }, ic(gIc), el("div", { class: "grow" }, el("div", { class: "t1" }, title), el("div", { class: "sub" }, desc)), cur === id && ic("check"))));
  document.body.append(m);
  const r = anchor.getBoundingClientRect(), mw = m.offsetWidth, mh = m.offsetHeight;
  const x = Math.min(Math.max(8, r.right - mw), innerWidth - mw - 8);
  const y = r.bottom + 4 + mh > innerHeight - 8 ? r.top - mh - 4 : r.bottom + 4;
  m.style.left = x + "px"; m.style.top = Math.max(8, y) + "px";
  menuEl = m;
  m.querySelector(".mi").focus();
}

function tile(g) {
  const busy = g.running || g.starting;
  const more = el("button", { class: "card-ic", title: "خيارات " + g.name, "aria-label": "خيارات " + g.name, onclick: (e) => gameMenu(g, e.currentTarget) }, ic("more"));
  const shortMap = { default: "افتراضي", max_close: "أقصى", quiet: "هادئ" };
  let picked = gameModeChoice.get(g.id) || S.settings.boost_mode || "default";
  const modeLbl = el("span", {}, "وضع: " + (shortMap[picked] || "افتراضي"));
  const modeBtn = el("button", {
    class: "modebtn",
    title: "اختر وضع تشغيل اللعبة (افتراضي / أقصى / هادئ)",
    onclick: (e) => openModeMenu(g, e.currentTarget, (next) => {
      picked = next;
      modeLbl.textContent = "وضع: " + (shortMap[next] || "افتراضي");
    }),
  }, modeLbl, ic("down"));

  return el("div", { class: "tile" + (g.running ? " live" : ""), oncontextmenu: (e) => { e.preventDefault(); gameMenu(g, more); } }, cover(g),
    el("div", { class: "meta" },
      el("div", { class: "meta-top" },
        el("div", { class: "meta-title" },
          el("div", { class: "name", dir: "auto", title: g.name }, g.name),
          el("div", { class: "sub" }, srcName[g.source] || "مجلد ألعاب")),
        el("div", { class: "card-tools" }, more)),
      el("div", { class: "acts" },
        btn("p", busy ? null : "play", g.running ? "تعمل" : g.starting ? "يبدأ…" : "تشغيل", () => play(g, picked), { disabled: busy || !g.playable }),
        modeBtn)));
}
/* Launchers get their own tab; folders and added games share "أخرى". */
const tabOf = (g) => (g.source === "folder" || g.source === "custom" ? "other" : g.source);
const tabOrder = ["steam", "epic", "battle.net", "xbox", "riot", "ea", "ubisoft", "gog", "rockstar", "other"];
let gtab = "all";
function gamesPage() {
  const add = btn("b", "add", "إضافة لعبة", async () => { if (await call("game_add")) toast("أُضيفت. شغّلها من هنا أو من أي مكان، وسيعمل وضع اللعب معها."); });
  const rescan = icon("scan", "بحث من جديد", async () => { await invoke("games", { rescan: true }).catch(() => {}); refresh(); });
  const head = el("div", { class: "h2", style: "margin-top:0;margin-bottom:12px" }, el("h1", {}, "الألعاب"), el("div", { class: "row" }, rescan, add));
  if (!gamesList) return [head, el("div", { class: "prog" })];
  const all = gamesList.games, visible = all.filter((g) => !g.hidden), hidden = all.filter((g) => g.hidden);
  const tabs = tabOrder.filter((t) => visible.some((g) => tabOf(g) === t));
  if (gtab !== "all" && !tabs.includes(gtab)) gtab = "all";
  const shown = visible.filter((g) => gtab === "all" || tabOf(g) === gtab);
  shown.sort((a, b) => (b.running || b.starting) - (a.running || a.starting));
  const tab = (id, t, n) => el("button", { class: "tab", role: "tab", "aria-selected": String(gtab === id), onclick: () => { gtab = id; refresh(); } }, el("span", {}, t), el("span", { class: "n" }, String(n)));
  return [head,
    tabs.length > 1 && el("div", { class: "tabs", role: "tablist" }, tab("all", "الكل", visible.length), ...tabs.map((t) => tab(t, t === "other" ? "أخرى" : srcName[t] || t, visible.filter((g) => tabOf(g) === t).length))),
    gamesList.scanning && el("div", { class: "prog", style: "margin:0 0 16px" }), ...suggestions(),
    shown.length === 0 && el("div", { class: "card" }, gamesList.scanning ? empty("game", "نبحث عن ألعابك…", "نقرأ مكتبات المشغّلات ومجلدات الألعاب في كل الأقراص.")
      : empty("game", "لم نجد ألعاباً بعد", "أضف لعبتك يدوياً، أو شغّلها بملء الشاشة وسنقترح إضافتها.")),
    shown.length > 0 && el("div", { class: "gamegrid" }, ...shown.map(tile)),
    el("div", { class: "sub", style: "margin-top:16px" }, "التشغيل من هنا يفعّل وضع اللعب فوراً. ولو شغّلت اللعبة من مكان آخر، يتفعّل وحده عند ظهورها."),
    hidden.length > 0 && el("div", { class: "card only", style: "margin-top:16px" }, exp("hidden", "ألعاب مخفية (" + hidden.length + ")",
      ...hidden.map((g) => row("eyeoff", g.name, srcName[g.source] || "مجلد ألعاب", btn("b", null, "إظهار", () => call("game_hide", { id: g.id, hidden: false }))))))];
}

/* ---------- tune ---------- */
const tweakText = {
  game_mode: ["game", "وضع اللعب في Windows", "يعطي الأولوية للعبة ويؤجل أعمال الخلفية وتحديثات Windows أثناء اللعب."],
  no_bg_record: ["record", "إيقاف التسجيل في الخلفية", "Game Bar لا يسجّل آخر دقائق اللعب باستمرار. التصوير اليدوي يبقى يعمل."],
  windowed_opt: ["window", "تحسينات الألعاب في نافذة", "استجابة أسرع للألعاب بنافذة أو بلا حدود (Borderless)."],
  mouse_raw: ["cursor", "إيقاف تسريع الماوس", "حركة ثابتة ودقيقة للتصويب. هذا خيار «Enhance pointer precision»."],
  no_hotkeys: ["keyboard", "إيقاف اختصار Sticky Keys", "لا تقطع نافذة Sticky Keys لعبك عند ضغط Shift عدة مرات."],
  gpu_high: ["gpu", "كرت الشاشة الأقوى للألعاب", "للأجهزة بكرتين: تعمل كل لعبة على الكرت المنفصل. لا يغيّر ما اخترته بنفسك لأي لعبة."],
};
/* Disk cleanup: sizes come from clean_status; nothing is deleted until a button is pressed. */
/* Left-to-right isolate so "155 KB" keeps its order inside Arabic text. */
const size = (b) => "⁦" + sizeRaw(b) + "⁩";
const sizeRaw = (b) => b >= 1073741824 ? (b / 1073741824).toFixed(1) + " GB" : b >= 1048576 ? (b / 1048576).toFixed(0) + " MB" : b >= 1024 ? (b / 1024).toFixed(0) + " KB" : b + " B";
async function runClean(kind, label) {
  try { const s = await invoke("clean_run", { kind }); toast(s.files ? `نظّفنا ${label}: ${s.files} ملف، ${size(s.bytes)}` : "لا يوجد ما يُنظَّف الآن."); }
  catch (e) { toast(String(e)); }
  cleanInfo = null; refresh();
}
function cleanSection() {
  const c = cleanInfo, s = S.settings;
  if (!c) return [el("h2", {}, "تنظيف القرص"), el("div", { class: "card" }, el("div", { class: "prog" }))];
  const when = c.last ? new Date(c.last * 1000).toLocaleString("ar", { dateStyle: "medium", timeStyle: "short" }) : null;
  return [el("h2", {}, "تنظيف القرص"),
    group(
      row("file", "الملفات المؤقتة", (c.temp.files ? `${c.temp.files} ملف · ${size(c.temp.bytes)}` : "نظيفة") + " · الأقدم من يوم فقط، والملفات المستخدمة تبقى.",
        btn("b", null, "تنظيف", () => runClean("temp", "الملفات المؤقتة"), { disabled: !c.temp.files })),
      row("warn", "تقارير الأعطال", (c.crash.files ? `${c.crash.files} ملف · ${size(c.crash.bytes)}` : "لا يوجد") + " · ملفات تحفظها البرامج حين تنهار.",
        btn("b", null, "تنظيف", () => runClean("crash", "تقارير الأعطال"), { disabled: !c.crash.files })),
      row("del", "سلة المهملات", c.bin.files ? `${c.bin.files} عنصر · ${size(c.bin.bytes)}` : "فارغة",
        btn("b", null, "تفريغ", async () => { if (await ask("تفريغ سلة المهملات؟", `${c.bin.files} عنصر (${size(c.bin.bytes)}) تُحذف نهائياً ولا يمكن استرجاعها.`, "تفريغ", true)) runClean("bin", "سلة المهملات"); }, { disabled: !c.bin.files })),
      row("sync", "تنظيف تلقائي يومياً", "المؤقتات وتقارير الأعطال، وما بقي في سلة المهملات أكثر من 30 يوماً. لا يعمل أثناء اللعب.",
        sw("تنظيف تلقائي يومياً", s.clean_auto, (v) => call("save_settings", { value: { ...s, clean_auto: v }, autostart: S.autostart })))),
    when && el("div", { class: "sub", style: "margin-top:8px" }, `آخر تنظيف: ${when} · وفّرنا حتى الآن ${size(c.freed)}`)
  ];
}

function boostToolsSection() {
  if (!boostTools) return [];
  const g = boostTools.gpu;
  const nvmlDesc = g.nvml_available
    ? `${g.gpu_name || "NVIDIA"} · حدود المصنع: ${g.min_power_w ? Math.round(g.min_power_w) : "?"}–${g.max_power_w ? Math.round(g.max_power_w) : "?"}W (الافتراضي ${g.default_power_w ? Math.round(g.default_power_w) : "?"}W)`
    : "غير متاح (يتطلب كرت NVIDIA)";
  const abDesc = g.afterburner_path ? "مثبّت وجاهز للتبديل التلقائي من بروفايل كل لعبة" : "غير مثبّت (اختياري)";
  const fanDesc = boostTools.fancontrol_found
    ? "FanControl مثبّت · المنحنى الافتراضي: 50°→40%، 65°→70%، 75°→100% والمضخة 100%"
    : "FanControl غير مثبّت · يمكنك تثبيته للتحكم بالبروفايلات من صفحة الألعاب";
  const pmDesc = boostTools.presentmon_found
    ? "مثبّت وجاهز لقياس FPS و 1% Low بدون أي حقن"
    : "ضع PresentMon.exe داخل مجلد الأدوات لتفعيل قياس FPS و 1% Low تلقائياً";

  const mkNum = (ph) => el("input", { type: "number", step: "0.1", placeholder: ph, style: "width:78px;padding:5px 8px;border-radius:6px;background:var(--card);color:var(--fg);border:1px solid var(--line)" });
  const bInputs = [0, 1, 2].map(() => [mkNum("FPS"), mkNum("1% Low")]);
  const cInputs = [0, 1, 2].map(() => [mkNum("FPS"), mkNum("1% Low")]);
  const runAb = async () => {
    const parse = (arr) => arr.map(([a, b]) => ({ avg_fps: Number(a.value), low_1_pct_fps: Number(b.value) })).filter((x) => x.avg_fps > 0 && x.low_1_pct_fps > 0);
    try {
      abResult = await invoke("ab_evaluate", { input: { baseline: parse(bInputs), candidate: parse(cInputs) } });
      refresh();
    } catch (e) { toast(String(e)); }
  };

  return [
    el("h2", {}, "قياس الإطارات المدمج ومختبر A/B"),
    group(
      row("game", "قياس الإطارات المدمج (Windows ETW)",
        "مدمج بالكامل داخل Hush بدون تحميل أي ملفات خارجية وبدون حقن — يقيس متوسط FPS و 1% Low تلقائياً ويعرض المقارنة في الرئيسية.",
        badge("ok", "مدمج وتلقائي")),
    ),
    el("div", { class: "card only", style: "margin-top:12px" }, exp("ablab", "مختبر A/B (تحقق إحصائي قبل وبعد — 3 قياسات)",
      el("div", { style: "padding:12px 16px;display:grid;gap:8px" },
        el("div", { class: "sub" }, "أدخل 3 قياسات قبل التعديل و3 بعد التعديل؛ يُبقي Hush الخيار فقط إذا كان التحسّن أكبر من تذبذب القياس."),
        el("div", { class: "row tight", style: "gap:6px;flex-wrap:wrap" }, el("strong", { style: "min-width:52px" }, "قبل:"), ...bInputs.flatMap(([a, b], i) => [el("span", { class: "sub" }, `#${i + 1}`), a, b])),
        el("div", { class: "row tight", style: "gap:6px;flex-wrap:wrap" }, el("strong", { style: "min-width:52px" }, "بعد:"), ...cInputs.flatMap(([a, b], i) => [el("span", { class: "sub" }, `#${i + 1}`), a, b])),
        el("div", { class: "row", style: "margin-top:4px;gap:10px;align-items:center" },
          btn("p", "scan", "تحليل النتيجة", runAb),
          abResult && badge(abResult.keep ? "ok" : "warn", abResult.keep ? "موصى بالإبقاء" : "لا يُفعّل")),
        abResult && el("div", { class: "sub" }, abResult.reason)))),
  ];
}

function builtInGpuSection() {
  if (!boostTools) return [];
  const g = boostTools.gpu, nv = hwProbe ? hwProbe.nvapi : null;
  const connected = helperSt && helperSt.status === "pong";
  const minW = Math.round(g.min_power_w || 70), maxW = Math.round(g.max_power_w || 120), defW = Math.round(g.default_power_w || maxW);
  const canPower = g.nvml_available && minW < maxW;
  const canFan = nv && nv.fan_control_api_present;
  const canClk = nv && nv.clock_offset_api_present;

  const pRange = el("input", { type: "range", min: String(minW), max: String(maxW), value: String(defW), disabled: !connected || !canPower });
  const pVal = el("span", { class: "sub", style: "min-width:44px" }, defW + "W");
  pRange.oninput = () => { pVal.textContent = pRange.value + "W"; };

  const fRange = el("input", { type: "range", min: "30", max: "100", value: "60", disabled: !connected || !canFan });
  const fVal = el("span", { class: "sub", style: "min-width:44px" }, "60%");
  fRange.oninput = () => { fVal.textContent = fRange.value + "%"; };

  const cIn = el("input", { type: "number", min: "-200", max: "150", step: "15", value: "0", disabled: !connected || !canClk, style: "width:76px;padding:5px 8px;border-radius:6px;background:var(--card);color:var(--fg);border:1px solid var(--line)" });
  const mIn = el("input", { type: "number", min: "-500", max: "600", step: "50", value: "0", disabled: !connected || !canClk, style: "width:76px;padding:5px 8px;border-radius:6px;background:var(--card);color:var(--fg);border:1px solid var(--line)" });

  const startHelper = async () => {
    try {
      await invoke("hw_helper_start");
      toast("تم طلب صلاحية المدير للمساعد المرفوع…");
      setTimeout(async () => { helperSt = await invoke("hw_helper_status").catch(() => null); refresh(false); }, 1800);
    } catch (e) { toast(String(e)); }
  };

  const applyClocks = async () => {
    try {
      const secs = await invoke("hw_set_gpu_clocks", { coreMhz: Number(cIn.value), memMhz: Number(mIn.value) });
      if (secs) {
        clockConfirmLeft = secs;
        toast(`طُبّقت الإزاحة — أكّد الاستقرار خلال ${secs} ثانية وإلا ستعود تلقائياً`);
      } else {
        clockConfirmLeft = 0;
        toast("أُعيدت الإزاحة إلى 0 MHz");
      }
      refresh(false);
    } catch (e) { toast(String(e)); }
  };

  return [
    el("h2", {}, "تحكم كرت الشاشة المدمج (بديل Afterburner)"),
    group(
      row("shield", "المساعد المرفوع للتحكم بالعتاد",
        connected ? `متصل (PID ${helperSt.pid}) · يتحكم بالكرت بأمان ويعيد كل شيء عند الإغلاق أو السكون`
          : "الواجهة تعمل كمستخدم عادي. فعّل المساعد المرفوع لتمكين ضبط الطاقة والمروحة والترددات مباشرة.",
        connected ? badge("ok", "متصل") : btn("p", "power", "تفعيل التحكم المباشر", startHelper)),
      row("power", "حد الطاقة (ضمن حدود المصنع المقروءة)",
        canPower ? `النطاق المصنعي لكرتك: ${minW}W – ${maxW}W (الافتراضي ${defW}W)` : "غير مدعوم على هذا الكرت",
        el("div", { class: "row tight", style: "gap:8px" }, pRange, pVal,
          btn("b", null, "تطبيق", () => call("hw_set_gpu_power", { watts: Number(pRange.value) }, `تم ضبط الطاقة إلى ${pRange.value}W`), { disabled: !connected || !canPower }))),
      row("speed", "مروحة كرت الشاشة المدمجة (NVAPI)",
        nv ? nv.fan_control_note : "جاري فحص قدرات NVAPI…",
        el("div", { class: "row tight", style: "gap:8px" }, fRange, fVal,
          btn("b", null, "تطبيق", () => call("hw_set_gpu_fan", { pct: Number(fRange.value) }, `مروحة الكرت ${fRange.value}%`), { disabled: !connected || !canFan }),
          btn("b", null, "تلقائي", () => call("hw_restore_gpu_fan", {}, "أُرجعت مروحة الكرت للوضع التلقائي"), { disabled: !connected || !canFan }))),
      row("gpu", "إزاحة الترددات (مع تراجع تلقائي 15 ثانية)",
        nv ? nv.clock_offset_note : "جاري فحص قدرات NVAPI…",
        el("div", { class: "row tight", style: "gap:6px;flex-wrap:wrap" },
          el("span", { class: "sub" }, "نواة:"), cIn,
          el("span", { class: "sub" }, "ذاكرة:"), mIn,
          btn("b", null, "تطبيق", applyClocks, { disabled: !connected || !canClk }))),
      clockConfirmLeft > 0 && row(ic("warn", "ic cwarn", true), "تأكيد استقرار الترددات",
        `سيتم التراجع تلقائياً إلى 0 MHz خلال ${clockConfirmLeft} ثانية ما لم تؤكد الاستقرار.`,
        btn("p", "ok", "تأكيد الاستقرار", async () => { await call("hw_confirm_gpu_clocks", {}, "تم تأكيد الاستقرار"); clockConfirmLeft = 0; refresh(false); })),
    ),
  ];
}

function builtInBoardFansSection() {
  const pw = hwProbe ? hwProbe.pawnio : null;
  const roleOpts = [
    ["unassigned", "غير معرّف (BIOS Auto — لا يُلمس)"],
    ["pump", "مضخة مائية (مقفلة 100% / BIOS — ممنوع تخفيضها)"],
    ["case_fan", "مروحة كيس (منحنى max(CPU,GPU) · حد أدنى 30%)"],
    ["radiator_fan", "مروحة راديتر (منحنى max(CPU,GPU) · حد أدنى 35%)"],
  ];
  const saveRole = async (idx, role) => {
    const next = fanHeaders.map((h, i) => i === idx ? { ...h, role, pump_mode: role === "pump" ? "bios_auto" : h.pump_mode } : h);
    fanHeaders = next;
    await call("fan_headers_save", { headers: next }, role === "pump" ? "تم قفل المنفذ كمضخة (لن تُخفّض أبداً)" : "حُفظ تعريف المنفذ");
  };
  return [
    el("h2", {}, "تحكم مراوح اللوحة الأم المدمج (PawnIO — بلا WinRing0)"),
    group(
      row("shield", "حالة تعريف PawnIO الموقّع",
        pw ? `${pw.dll_loaded ? `PawnIOLib v${pw.version || "?"}` : "PawnIO غير مثبّت"} · ${pw.access_note}` : "جاري الفحص…",
        pw && pw.dll_loaded ? badge("ok", "PawnIO جاهز") : badge("off", "غير مثبّت")),
      row(ic("warn", "ic cwarn", true), "تنبيه مهم حول مضخة التبريد المائي (AIO Pump)",
        "تبقى جميع المنافذ على BIOS Auto ولا يُلمس أي منفذ غير معرّف. عرّف منفذ المضخة (مثل SYS_FAN_PUMP / CPU_OPT) كـ «مضخة مائية» لقفله نهائياً.",
        btn("b", "undo", "إرجاع كل المراوح لـ BIOS", () => call("hw_restore_board_fans", {}, "أُرجعت كل المراوح إلى BIOS Auto"))),
      ...fanHeaders.map((h, idx) => row("speed", h.label,
        h.role === "pump" ? "مقفلة كمضخة (BIOS / 100% فقط — ممنوع تخفيضها)" : h.role === "unassigned" ? "غير معرّف — يعمل بتحكم BIOS Auto ولا يُلمس" : "يتبع منحنى max(CPU, GPU) مع Hysteresis",
        el("select", {
          style: "padding:6px 8px;border-radius:6px;background:var(--card);color:var(--fg);border:1px solid var(--line);max-width:250px",
          onchange: (e) => saveRole(idx, e.target.value),
        }, ...roleOpts.map(([v, t]) => { const o = el("option", { value: v }, t); if (h.role === v) o.selected = true; return o; })))),
    ),
  ];
}

function smartPlanCard() {
  const s = S.settings;
  const ap = tele ? tele.autopilot : null;
  const connected = (tele && tele.helper_connected) || (helperSt && helperSt.status === "pong");
  const startHelper = async () => {
    try {
      await invoke("hw_helper_start");
      toast("تم طلب الموافقة لتفعيل التحكم التلقائي بالعتاد…");
      setTimeout(async () => {
        helperSt = await invoke("hw_helper_status").catch(() => null);
        tele = await invoke("live_telemetry").catch(() => tele);
        refresh(false);
      }, 1800);
    } catch (e) { toast(String(e)); }
  };
  return el("div", { class: "card group", id: "ap-plan" },
    row(ic("sparkle", "ic cacc", true),
      ap ? ap.headline : "الوضع التلقائي الذكي جاهز",
      ap ? ap.reason : "يراقب حرارة جهازك وأداء اللعبة تلقائياً ويرفع الأداء بأمان.",
      ap && badge(coolingBadgeKind(ap.cooling), ap.cooling_label)),
    ap && ap.plan_steps && ap.plan_steps.length > 0 && el("div", { class: "item" },
      el("div", { class: "t1", style: "font-weight:600;font-size:13px" }, "ماذا سيفعل Hush تلقائياً عند اللعب؟"),
      el("ul", { class: "planlist" }, ...ap.plan_steps.map((st) => el("li", {}, ic("ok"), el("span", {}, st))))),
    row("shield", "التحكم التلقائي بطاقة الكرت والمروحة",
      connected ? "مفعّل وجاهز — يضبط Hush طاقة الكرت ضمن حدود المصنع ويبرده تلقائياً بدون كسر سرعة خطير، ويعيد كل شيء عند إغلاق اللعبة أو النوم."
        : "اختياري: فعّله بضغطة واحدة ليتمكن Hush من ضبط كفاءة الكرت وتبريده وقياس الإطارات المدمج تلقائياً أثناء اللعب.",
      connected ? badge("ok", "مفعّل") : btn("p", "power", "تفعيل التحكم التلقائي", startHelper)),
  );
}

function appIconEl(a) {
  const box = el("div", { class: "appico" });
  const fill = (url) => {
    if (url) box.replaceChildren(el("img", { src: url, alt: "" }));
    else box.replaceChildren(ic("app"));
  };
  if (!a.path) { fill(null); return box; }
  if (appIcons.has(a.path)) fill(appIcons.get(a.path));
  else {
    fill(null);
    invoke("prog_icon", { path: a.path }).catch(() => null).then((u) => { appIcons.set(a.path, u || null); fill(u); });
  }
  return box;
}

function keepRunningSection() {
  const s = S.settings;
  const keptList = s.keep_running || [];
  const apps = (runApps && runApps.apps) || [];
  const services = (runApps && runApps.services) || [];
  const inactive = (runApps && runApps.saved_inactive) || [];

  const toggleGroup = async (groupItem) => {
    const exes = groupItem.exes.map((x) => x.toLowerCase());
    const next = groupItem.kept
      ? keptList.filter((k) => !exes.includes(k.toLowerCase()))
      : [...keptList, ...exes.filter((x) => !keptList.some((k) => k.toLowerCase() === x))];
    await call("save_settings", { value: { ...s, keep_running: next }, autostart: S.autostart });
    runApps = await invoke("running_apps").catch(() => runApps);
    refresh(false);
  };

  const renderGroupGrid = (list) => {
    const q = appSearch.trim().toLowerCase();
    const shown = list.filter((a) => !q || a.name.toLowerCase().includes(q) || a.source.toLowerCase().includes(q) || a.exes.some((x) => x.includes(q)));
    if (shown.length === 0) {
      return el("div", { class: "card", id: "keep-grid" },
        el("div", { class: "sub" }, appTab === "apps" ? "لا توجد تطبيقات مفتوحة مطابقة الآن." : "لا توجد خدمات خلفية مطابقة الآن."));
    }
    return el("div", { class: "appgrid", id: "keep-grid" }, ...shown.map((a) => {
      const subText = a.is_service
        ? `${a.exes.length > 1 ? `${a.exes.length} خدمات · ` : "خدمة · "}${a.source}`
        : [a.source && a.source.toLowerCase() !== a.name.toLowerCase() ? a.source : null, a.instances > 1 ? `×${a.instances}` : "يعمل الآن"].filter(Boolean).join(" · ");
      return el("button", {
        class: "appcard" + (a.kept ? " kept" : ""),
        title: a.is_service ? `${a.name}: ${a.exes.join(", ")}` : (a.path || a.exes.join(", ")),
        onclick: () => toggleGroup(a),
      },
        appIconEl(a),
        el("div", { class: "appinfo" },
          el("div", { class: "appname", dir: "auto" }, a.name),
          el("div", { class: "appmeta", dir: "auto" }, subText)),
        el("div", { class: "appchk" }, ic("check")));
    }));
  };

  const tabBtn = (id, label, count) => el("button", {
    class: "tab",
    role: "tab",
    "aria-selected": String(appTab === id),
    onclick: () => { appTab = id; refresh(false); },
  }, el("span", {}, label), el("span", { class: "n" }, String(count)));

  const searchIn = el("input", {
    type: "search",
    value: appSearch,
    placeholder: appTab === "apps" ? "ابحث في التطبيقات المفتوحة…" : "ابحث في خدمات الخلفية أو المصدر (Apple، VMware…)",
    oninput: (e) => {
      appSearch = e.target.value;
      const g = $("keep-grid");
      if (g) g.replaceWith(renderGroupGrid(appTab === "apps" ? apps : services));
    },
  });

  return [
    el("div", { class: "h2" },
      el("h2", {}, `تطبيقات وخدمات تبقى مفتوحة بجانب لعبتك (${keptList.length})`),
      btn("b", "scan", "تحديث", async () => { runApps = await invoke("running_apps").catch(() => runApps); refresh(false); })),
    el("div", { class: "sub", style: "margin:-4px 0 10px" }, "في «الوضع الأقصى» يرسل Hush إغلاقاً لطيفاً لتطبيقات الخلفية غير المحددة هنا عند بدء اللعبة فقط (لا يقتل التطبيقات التي فيها ملفات غير محفوظة، ولا يلمس خدمات النظام أو الـ VPN أو أي تطبيق تفتحه أثناء اللعب)."),
    el("div", { class: "appbar" },
      el("div", { class: "tabs", role: "tablist", style: "margin:0" },
        tabBtn("apps", "التطبيقات", apps.length),
        tabBtn("services", "خدمات الخلفية", services.length)),
      searchIn),
    renderGroupGrid(appTab === "apps" ? apps : services),
    inactive.length > 0 && el("div", { class: "card", style: "margin-top:8px;padding:10px 14px" },
      el("div", { class: "sub", style: "margin-bottom:6px" }, "استثناءات محفوظة مسبقاً (غير شغالة حالياً):"),
      el("div", { style: "display:flex;flex-wrap:wrap;gap:6px" }, ...inactive.map((exe) =>
        el("span", { class: "chip" }, exe.replace(/\.exe$/i, ""),
          el("button", {
            class: "chipbtn",
            title: "إزالة",
            onclick: async () => {
              const next = keptList.filter((k) => k.toLowerCase() !== exe.toLowerCase());
              await call("save_settings", { value: { ...s, keep_running: next }, autostart: S.autostart });
              runApps = await invoke("running_apps").catch(() => runApps);
              refresh(false);
            },
          }, "×"))))),
  ];
}

function smartAutoPilotSection() {
  const s = S.settings;
  const cur = s.boost_mode || "default";
  const modes = [
    ["default", "sparkle", "الوضع الافتراضي (تخفيف فقط)", "يخفف برامج الخلفية دون إغلاقها، مع الوضع الذكي الذي يراقب الحرارة ويرفع أداء الكرت تدريجياً بأمان."],
    ["max_close", "flash", "الوضع الأقصى (إغلاق الخلفية الآمن)", "يغلق تطبيقات الخلفية المفتوحة بلطف (بدون قتل قسري، مع حماية ملفاتك غير المحفوظة والـ VPN وخدمات النظام وبرامجك المختارة) لمرة واحدة عند بدء اللعب."],
    ["quiet", "leaf", "الوضع الهادئ", "تخفيف خفيف للخلفية مع الحفاظ على هدوء المراوح وإعدادات المصنع للكرت."],
  ];
  return [
    el("div", { class: "row tight", style: "justify-content:space-between; margin:0 0 10px" },
      el("h2", { style: "margin:0" }, "أوضاع اللعب والأداء (قابلة للتبديل حتى أثناء اللعب)"),
      btn("b", "undo", "أرجع كل شيء", async () => {
        if (await ask("إرجاع كل شيء؟", "سيُوقف وضع اللعب وتُعاد إعدادات الطاقة والكرت والمراوح والتحسينات إلى وضعها الأصلي.", "أرجع كل شيء")) {
          await call("revert_all", {}, "تم إرجاع كل الإعدادات إلى وضعها الأصلي");
        }
      })),
    el("div", { class: "modegrid" }, ...modes.map(([id, g, title, desc]) =>
      el("button", { class: "modecard" + (cur === id ? " on" : ""), onclick: () => switchBoostMode(id) },
        el("div", { class: "mhead" }, ic(g, "", cur === id), el("span", {}, title)),
        el("div", { class: "sub" }, desc)))),
    smartPlanCard(),
    ...keepRunningSection(),
  ];
}

function tune() {
  const head = el("h1", { class: "top" }, "التحسينات");
  if (!facts || !tw) return [head, el("div", { class: "prog" })];
  const [list, changed] = tw;
  return [head,
    ...smartAutoPilotSection(),
    el("div", { class: "h2" }, el("h2", {}, "فحص الجهاز"), icon("scan", "فحص من جديد", async () => { facts = await invoke("diagnose"); boostTools = await invoke("boost_tools_status").catch(() => boostTools); tele = await invoke("live_telemetry").catch(() => tele); refresh(); })),
    group(...checks().sort((a, b) => ["warn", "info", "ok"].indexOf(a[0]) - ["warn", "info", "ok"].indexOf(b[0])).map(checkRow)),
    ...cleanSection(),
    el("h2", {}, "إعدادات Windows الآمنة"),
    el("div", { class: "sub", style: "margin:-4px 0 8px" }, "كلها من إعدادات Windows نفسها ولحسابك فقط. نحفظ القيمة الأصلية قبل أي تغيير."),
    group(...list.map((t) => { const [g, n, d] = tweakText[t.id]; return row(g, n, d, sw(n, t.on, (v) => call("tweak_set", { id: t.id, on: v }))); })),
    el("div", { class: "foot" }, btn("b", "undo", "استرجاع القيم الأصلية", async () => { if (await ask("استرجاع القيم الأصلية؟", "نعيد كل إعداد غيّره Hush إلى ما كان عليه قبله.", "استرجاع")) call("tweaks_restore", {}, "أُعيدت القيم الأصلية"); }, { disabled: !changed })),
    el("div", { class: "card only expert-box" }, exp("expert_tools", "إعدادات متقدمة (للخبراء فقط — تحكم يدوي بكرت الشاشة ومختبر A/B)",
      el("div", { class: "expert-inner" },
        el("div", { class: "sub", style: "margin-bottom:8px" }, "لا تحتاج لفتح هذا القسم للاستخدام اليومي؛ الوضع التلقائي الذكي يتكفّل بكل شيء بأمان، ومراوح اللوحة الأم والتبريد المائي تبقى دائماً على تحكم BIOS التلقائي ولا تُلمس."),
        ...builtInGpuSection(),
        ...boostToolsSection()))),
    el("div", { class: "card only" }, exp("not", "ما لا يفعله Hush، ولماذا",
      row(ic("bad", "ic cdim"), "لا يغلق برامجك ولا يوقفها", "يخففها فقط، فلا تضيع رسالة أو ملف لم يُحفظ."),
      row(ic("bad", "ic cdim"), "لا يعطّل الحماية أو التحديثات", "Defender وMemory Integrity وSecure Boot تبقى كما هي، وبعض الألعاب تشترطها."),
      row(ic("bad", "ic cdim"), "لا «منظف رام» ولا تعديلات شبكة وخدمات بالجملة", "أغلبها بلا فائدة مثبتة، وبعضها يضر الثبات."),
      row(ic("bad", "ic cdim"), "لا يتجاوز حدود الأمان أبداً", "لا يرفع الجهد ولا يعدل BIOS ولا يلمس منافذ المراوح غير المعرّفة أو المضخة.")))];
}

/* ---------- activity ---------- */
function activity() {
  const when = (t) => new Date(t * 1000).toLocaleString("ar", { dateStyle: "short", timeStyle: "short" });
  const look = (l) => l === "bad" ? ["bad", "cbad", true] : l === "warn" ? ["warn", "cwarn", true] : l === "ok" ? ["flash", "cacc", true] : ["info", "cdim", false];
  return [el("h1", { class: "top" }, "السجل"),
    evs.length === 0 && el("div", { class: "card" }, empty("record", "لا توجد أحداث", "كل ما يفعله Hush يظهر هنا.")),
    evs.length > 0 && group(...evs.slice(0, 150).map((e) => { const [g, c, f] = look(e.level); return el("div", { class: "row item" }, ic(g, "ic " + c, f),
      el("div", { class: "grow" }, el("div", { class: "t1" }, e.text), e.path && el("div", { class: "sub path", title: e.path }, base(e.path))), el("span", { class: "sub", style: "white-space:nowrap" }, when(e.time))); }))];
}
function settings() {
  const s = S.settings;
  const save = (c, auto = S.autostart) => call("save_settings", { value: { ...s, ...c }, autostart: auto });
  const tog = (t, k, dis) => sw(t, s[k], (v) => save({ [k]: v }), dis);
  const cat = (c) => {
    const on = s.cats.includes(c.id);
    return el("div", { class: "sect" + (s.throttle ? "" : " dim") }, exp("cat" + c.id,
      el("span", { class: "row tight" }, ic(catIcon[c.id] || "leaf", "ic"), el("span", { class: "grow t1" }, catName[c.id] || c.id),
        el("span", { onclick: (e) => e.stopPropagation() }, sw(catName[c.id], on, (v) => save({ cats: v ? [...s.cats, c.id] : s.cats.filter((x) => x !== c.id) })))),
      el("div", { class: "chips" }, ...c.names.map((n) => el("span", { class: "chip" }, n)))));
  };
  const general = group(row("power", "التشغيل مع Windows", "يبدأ بهدوء بجانب الساعة ليكتشف ألعابك تلقائياً.", sw("التشغيل مع Windows", S.autostart, (v) => save({}, v))),
    row("bell", "الإشعارات", "عند تفعيل وضع اللعب أو تحذيرات الحرارة.", tog("الإشعارات", "notify")),
    row("theme", "المظهر", null, el("select", { "aria-label": "المظهر", onchange: (e) => save({ theme: e.target.value }) }, ...[["system", "حسب Windows"], ["light", "فاتح"], ["dark", "داكن"]].map(([v, t]) => el("option", { value: v, selected: s.theme === v }, t)))),
    row("bg", "البقاء في الخلفية عند الإغلاق", "للإنهاء: زر يمين على الأيقونة قرب الساعة.", tog("البقاء في الخلفية", "background")));
  const foot = [el("h2", {}, "التحديثات"), S.update && updateCard(),
    group(row("sync", "الإصدار " + S.version, "يبحث في GitHub (DeloNest/hush) مرتين يومياً. التحديثات موقّعة.", btn("b", null, "بحث عن تحديث", async () => { const r = await call("update_check"); if (r === false) toast("عندك أحدث إصدار."); })),
      row("power", "التحديث التلقائي", "يثبّت حين تكون النافذة مغلقة ولا تلعب.", tog("التحديث التلقائي", "auto_update")))];
  return [el("h1", { class: "top" }, "إعدادات الألعاب"),
    group(row("game", "التفعيل التلقائي", "يبدأ عند تشغيل لعبة وينتهي بعد إغلاقها بربع دقيقة.", tog("التفعيل التلقائي", "auto")),
      row("power", "رفع وضع الطاقة", "«الأداء العالي» أثناء اللعب. لا نغيّر خطة اخترتها بنفسك.", tog("رفع وضع الطاقة", "power")),
      row("battery", "على البطارية أيضاً", "يستنزف البطارية ويرفع الحرارة.", tog("على البطارية أيضاً", "battery", !s.power)),
      row("leaf", "تخفيف تطبيقات الخلفية", "أولوية أقل للمعالج والقرص والذاكرة، ووضع الكفاءة مثل مدير المهام. لا يُغلق شيء.", tog("تخفيف تطبيقات الخلفية", "throttle")),
      row("sparkle", "اقتراح ألعاب جديدة", "إذا عمل برنامج بملء الشاشة ولم نعرفه، نسألك إن كان لعبة.", tog("اقتراح ألعاب جديدة", "suggest"))),
    el("h2", {}, "ما يُخفَّف أثناء اللعب"),
    el("div", { class: "card group" }, ...cats.map(cat),
      s.extra.length > 0 && el("div", { class: "row item" }, ic("add", "ic"), el("div", { class: "grow" }, el("div", { class: "t1" }, "أضفتها بنفسك"),
        el("div", { class: "chips" }, ...s.extra.map((x) => el("span", { class: "chip" }, x, el("button", { class: "chipbtn", title: "إزالة", onclick: () => save({ extra: s.extra.filter((y) => y !== x) }) }, "×"))))))),
    el("div", { class: "sub", style: "margin-top:8px" }, "لا نلمس أبداً: اللعبة (مع Anti-cheat)، المشغّلات، Discord والصوت، التسجيل والبث، برامج كرت الشاشة، وHush."),
    el("h2", {}, "عام"), general, foot];
}

const media = matchMedia("(prefers-color-scheme: dark)");
function theme() {
  const t = S ? (S.settings.theme || "dark") : "dark";
  document.documentElement.dataset.theme = t === "system" ? (media.matches ? "dark" : "light") : t;
  win.setTheme(t === "system" ? null : t).catch(() => {});
}
media.addEventListener("change", theme);

let seq = 0;
async function refresh(full) {
  const n = ++seq;
  try {
    const s = await invoke("snapshot");
    const loads = [];
    if (page === "games") loads.push(invoke("games", { rescan: false }).then((x) => (gamesList = x)));
    if (page === "tune" || (page === "home" && (full || !facts))) loads.push(invoke("diagnose").then((x) => (facts = x)));
    if (page === "tune") loads.push(invoke("tweaks_list").then((x) => (tw = x)), invoke("live_telemetry").then((x) => (tele = x)).catch(() => {}), invoke("running_apps").then((x) => (runApps = x)).catch(() => {}));
    if (page === "tune" && (full || !cleanInfo)) loads.push(invoke("clean_status").then((x) => (cleanInfo = x)), invoke("boost_tools_status").then((x) => (boostTools = x)).catch(() => {}), invoke("hw_probe").then((x) => (hwProbe = x)).catch(() => {}), invoke("fan_headers_get").then((x) => (fanHeaders = x)).catch(() => {}), invoke("hw_helper_status").then((x) => { helperSt = x; clockConfirmLeft = x && x.pending_clock_confirm_s != null ? x.pending_clock_confirm_s : 0; }).catch(() => {}));
    if (page === "act") loads.push(invoke("events").then((x) => (evs = x)));
    if (page === "home") loads.push(invoke("live_telemetry").then((x) => (tele = x)).catch(() => {}), invoke("settings_advice").then((x) => (advice = x)).catch(() => {}));
    if (page === "set" && !cats.length) loads.push(invoke("categories").then((x) => (cats = x)));
    await Promise.all(loads);
    if (n !== seq) return;
    const old = S && S.settings.theme;
    S = s;
    if (old !== S.settings.theme) theme();
  } catch (e) {
    if (n === seq) $("page").replaceChildren(el("div", { class: "card row" }, ic("bad", "ic cbad", true), el("div", { class: "grow" }, "تعذّر قراءة البيانات: " + e)));
    return;
  }
  nav();
  try {
    $("page").replaceChildren(...pages[page][2]().flat().filter(Boolean));
  } catch (e) {
    $("page").replaceChildren(el("div", { class: "card row" }, ic("bad", "ic cbad", true), el("div", { class: "grow" }, "حدث خطأ غير متوقع في عرض الصفحة: " + e)));
  }
}

const cap = (g, t, f, c = "") => el("button", { class: "cap " + c, title: t, "aria-label": t, tabIndex: -1, onclick: f }, ic(g));
$("caps").append(cap("close", "إغلاق", () => win.close(), "x"), cap("max", "تكبير", () => win.toggleMaximize()), cap("min", "تصغير", () => win.minimize()));
window.addEventListener("blur", () => document.body.classList.add("inactive"));
window.addEventListener("focus", () => { document.body.classList.remove("inactive"); refresh(page === "home"); });
theme();
let pending = null;
window.__TAURI__.event.listen("changed", () => { if (!pending) pending = setTimeout(() => { pending = null; refresh(false); }, 400); });
setInterval(() => {
  if (!S || document.hidden || document.querySelector("dialog[open]")) return;
  if (page !== "home" && page !== "tune") return;
  invoke("live_telemetry").then((x) => {
    tele = x;
    const hd = $("hw-dash");
    if (hd && page === "home") hd.replaceWith(hardwareDashboard());
    const ap = $("ap-plan");
    if (ap && page === "tune") ap.replaceWith(smartPlanCard());
  }).catch(() => {});
}, 2500);
setInterval(() => { if (S && S.active && page === "home" && !document.querySelector("dialog[open]")) refresh(false); }, 30000);
go("home");
