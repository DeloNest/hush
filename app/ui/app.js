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
  const [size, ...ds] = ICONS[name][filled ? 1 : 0];
  const s = document.createElementNS(NS, "svg");
  s.setAttribute("viewBox", `0 0 ${size} ${size}`);
  s.setAttribute("class", "i " + cls);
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
let tele = null, advice = [], boostTools = null, hwProbe = null, helperSt = null, fanHeaders = [], clockConfirmLeft = 0, abResult = null;
const base = (p) => p.split("\\").pop();
function updateCard() {
  const u = S.update;
  return el("div", { class: "card" }, row(ic("sync", "ic cacc", true), "يتوفر تحديث: Hush " + u.version, u.notes.split("\n")[0] || null,
    btn("p", "sync", "تحديث", async () => { if (await ask("تحديث Hush؟", "سيُغلق Hush ويعود بعد التثبيت.\n\n" + u.notes, "تحديث")) call("update_install"); }, { disabled: u.busy })), u.busy && el("div", { class: "prog" }));
}
function hero() {
  const a = S.active;
  const who = S.games.length ? S.games.map((g) => g.name).join("، ") : "تفعيل يدوي";
  const sub = a ? `${who} · ${mins(S.since)}`
    : S.settings.auto ? "شغّل أي لعبة وسيبدأ وضع اللعب وحده، ثم يعيد كل شيء كما كان حين تخرج."
    : "التفعيل التلقائي مطفأ. فعّل وضع اللعب قبل أن تبدأ.";
  const b = a ? btn("b", "stop", "إيقاف", () => call("boost", { on: false }, "أعدنا كل شيء كما كان"))
    : btn("p", "flash", "تفعيل الآن", () => call("boost", { on: true }));
  return el("div", { class: "hero " + (a ? "on" : "") }, el("div", { class: "disc" }, ic(a ? "flash" : "game", "", true)),
    el("div", { class: "grow" }, el("h1", {}, a ? "وضع اللعب يعمل" : "جاهز للعب"), el("div", { class: "sub big" }, sub)), b);
}
const catName = { browsers: "المتصفحات", sync: "مزامنة الملفات", updaters: "المحدّثات وأدوات الخلفية", chat: "تطبيقات المراسلة", work: "تطبيقات العمل" };
const catIcon = { browsers: "globe", sync: "cloud", updaters: "sync", chat: "bell", work: "work" };
/* What holds the game back, measured every two seconds while playing. */
const limitText = {
  gpu: ["gpu", "warn", "كرت الشاشة هو الحد", "يعمل بكامل طاقته، والمعالج فيه مجال. لفريمات أكثر خفّف من إعدادات اللعبة: الدقة أو Render Resolution، الظلال، الجسيمات، والإضاءة. لا يوجد برنامج يقدر يزيد قوة الكرت."],
  cpu: ["speed", "warn", "المعالج هو الحد", "أنشط نواة شبه ممتلئة. حصن يخفف برامج الخلفية؛ ومن اللعبة خفّف ما يعتمد على المعالج: مدى الرؤية، الحشود، والفيزياء."],
  vram: ["gpu", "warn", "ذاكرة كرت الشاشة ممتلئة", "قد تسبب تقطيعاً مفاجئاً. خفّف جودة الخامات (Texture Resolution) أو الدقة."],
  ram: ["gauge", "warn", "ذاكرة الجهاز ممتلئة", "أغلق البرامج الثقيلة قبل اللعب."],
  throttle: ["speed", "bad", "المعالج يسخن أو مقيّد بالطاقة", "يعمل أبطأ من سرعته الأساسية وهو مشغول، وهذا سبب شائع لهبوط الفريمات المفاجئ. نظّف المراوح وفتحات التهوية، وفي اللابتوب وصّل الشاحن واختر وضع الأداء من برنامج الشركة. لا يوجد برنامج يقدر يتجاوز الحرارة."],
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
  return [el("h2", {}, "ما الذي يحدّ الأداء"), perfCard(), el("h2", {}, "ما يفعله حصن الآن"), group(
    row("power", "وضع الطاقة", S.power ? "على «الأداء الأفضل» حتى تنتهي الجلسة." : !S.settings.power ? "مطفأ من الإعدادات." : "لم يحتج تغييراً: خطتك عالية أصلاً، أو الجهاز على البطارية.", badge(S.power ? "ok" : "", S.power ? "مرفوع" : "كما هو")),
    row("leaf", "تطبيقات الخلفية", n ? `${n} عملية بأولوية أقل للمعالج والقرص والذاكرة وبوضع توفير الطاقة. لا شيء أُغلق.` : S.settings.throttle ? "لا توجد تطبيقات خلفية من القائمة تعمل الآن." : "التخفيف مطفأ من الإعدادات.", badge(n ? "ok" : "", n ? String(n) : "0"))),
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
    row("undo", "يعيد كل شيء بعد الخروج", "حتى لو أُغلق حصن أو انطفأ الجهاز فجأة.", onoff(true)))];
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
  if (facts.plan === "saver") out.push(["warn", "power", "خطة الطاقة على «توفير الطاقة»", "حصن يرفعها أثناء اللعب، لكنها تبطئ الجهاز في باقي الوقت.", ["إعدادات الطاقة", () => call("open_page", { id: "power" })]]);
  else if (facts.plan === "high" || facts.plan === "ultimate") out.push(["ok", "power", "خطة الطاقة عالية الأداء", "تركناها كما اخترتها.", null]);
  if (facts.hags === false) out.push(["info", "gpu", "جدولة كرت الشاشة (HAGS) مطفأة", "تفيد بعض الألعاب وتلزم لميزة توليد الإطارات (Frame Generation). جرّبها، وتحتاج إعادة تشغيل.", ["فتح الإعدادات", () => call("open_page", { id: "graphics" })]]);
  else if (facts.hags) out.push(["ok", "gpu", "جدولة كرت الشاشة (HAGS) مفعّلة", null]);
  if (facts.hvci) out.push(["info", "shield", "حماية الذاكرة (Memory Integrity) مفعّلة", "قد تكلّف بضعة بالمئة من الأداء، لكن Valorant وFACEIT وغيرها تشترطها. لا ننصح بإطفائها، ولن يطفئها حصن.", null]);
  if (facts.ram_load >= 85) out.push(["warn", "gauge", `الذاكرة ممتلئة ${facts.ram_load}%`, `من أصل ${facts.ram_gb} GB. أغلق ما لا تحتاجه قبل اللعب.`, null]);
  else out.push(["ok", "gauge", `الذاكرة ${facts.ram_gb} GB · مستخدم ${facts.ram_load}%`, null]);
  if (facts.disk_free_pct < 10) out.push(["warn", "storage", `قرص النظام شبه ممتلئ (${facts.disk_free_gb} GB متاحة)`, "امتلاء القرص يبطئ Windows والتحديثات وملفات الكاش للألعاب.", ["فتح التخزين", () => call("open_page", { id: "storage" })]]);
  return out;
}
const lvl = (k) => k === "warn" ? "cwarn" : k === "ok" ? "cok" : "cdim";
const checkRow = ([k, g, t, d, a]) => row(ic(g, "ic " + lvl(k), k !== "info"), t, d, k === "warn" && !a && badge("warn", "تنبيه"), a && btn(k === "warn" ? "p" : "b", null, a[0], a[1]));
function telemetryCard() {
  if (!tele) return null;
  const hw = tele.hardware, s = tele.sensors, b = tele.bench;
  const cpuParts = [`${Math.round(s.cpu.usage_pct)}% (أعلى نواة ${Math.round(s.cpu.core_max_pct)}%)`];
  if (s.cpu.clock_mhz) cpuParts.push(`${s.cpu.clock_mhz} MHz`);
  if (s.cpu.temp_c != null) cpuParts.push(`${Math.round(s.cpu.temp_c)}°C`);
  if (s.cpu.power_w != null) cpuParts.push(`${s.cpu.power_w.toFixed(0)}W`);

  const gpuParts = [];
  if (s.gpu.usage_pct != null) gpuParts.push(`${s.gpu.usage_pct}%`);
  if (s.gpu.temp_c != null) gpuParts.push(`${s.gpu.temp_c}°C`);
  if (s.gpu.power_w != null) gpuParts.push(`${s.gpu.power_w.toFixed(0)}W`);
  if (s.gpu.core_clock_mhz != null) gpuParts.push(`${s.gpu.core_clock_mhz} MHz`);
  if (s.gpu.vram_used_mb != null && s.gpu.vram_total_mb != null) gpuParts.push(`VRAM ${(s.gpu.vram_used_mb / 1024).toFixed(1)}/${(s.gpu.vram_total_mb / 1024).toFixed(1)} GB`);
  if (s.gpu.fan_pct != null) gpuParts.push(`المروحة ${s.gpu.fan_pct}%`);

  const rows = [
    row("gauge", hw.cpu_name || "المعالج", cpuParts.join(" · ")),
    row("gpu", s.gpu.name || hw.gpu_name || "كرت الشاشة", gpuParts.length ? gpuParts.join(" · ") : (s.gpu.vram_total_mb ? `VRAM ${(s.gpu.vram_total_mb / 1024).toFixed(0)} GB` : "قراءة غير مدعومة على هذا الكرت")),
    row("storage", "الذاكرة والقرص", `RAM ${(s.ram.used_mb / 1024).toFixed(1)}/${(s.ram.total_mb / 1024).toFixed(0)} GB (${s.ram.load_pct}%) · القرص ${Math.round(s.disk.busy_pct)}% (${s.disk.throughput_mb_s.toFixed(1)} MB/s)`),
  ];
  if (s.fans.length > 0) {
    rows.push(row("speed", "المراوح", s.fans.map((f) => `${f.name}: ${f.value} ${f.unit}`).join(" · ")));
  }
  if (b && b.stats) {
    const st = b.stats;
    rows.push(row("game", `قياس الإطارات (PresentMon)`, `المتوسط ${st.avg_fps.toFixed(0)} FPS · 1% Low: ${st.low_1_pct_fps.toFixed(0)} FPS · زمن الإطار ${st.avg_frametime_ms.toFixed(1)} ms`));
  } else if (b && b.state === "needs_admin") {
    rows.push(row("info", "قياس الإطارات (PresentMon)", "يتطلب PresentMon صلاحية سجل الأداء (Performance Log Users) أو مدير للقياس."));
  }
  if (tele.conflicts.length > 0) {
    rows.push(row(ic("warn", "ic cwarn", true), "أدوات ضبط تعمل حالياً", tele.conflicts.map((c) => c.name).join("، ") + " — سيتم التنبيه قبل أي تحكم بالعتاد لمنع التعارض."));
  }
  const board = [hw.board_vendor, hw.board_product].filter(Boolean).join(" ");
  return [
    el("div", { class: "row tight", style: "justify-content:space-between; margin:16px 0 8px" },
      el("h2", { style: "margin:0" }, "مراقبة العتاد والأداء الحية"),
      btn("b", "sync", "أرجع كل شيء", async () => {
        if (await ask("إرجاع كل شيء؟", "سيُوقف وضع اللعب وتُعاد أولوية العمليات وخطة الطاقة والتحسينات الدائمة إلى وضعها الأصلي.", "أرجع كل شيء")) {
          await call("revert_all", {}, "تم إرجاع كل الإعدادات إلى وضعها الأصلي");
        }
      })),
    el("div", { class: "card group", id: "tele-card" }, ...rows, board && el("div", { class: "sub", style: "padding:8px 16px" }, `اللوحة الأم: ${board}`)),
  ];
}
function home() {
  const warns = checks().filter((c) => c[0] === "warn");
  return [S.update && updateCard(), hero(), ...suggestions(),
    !S.autostart && el("div", { class: "card" }, row("power", "شغّل التطبيق مع Windows", "حتى يكتشف ألعابك دون أن تفتحه. يعمل بهدوء وبلا صلاحيات مسؤول.", btn("p", null, "تفعيل", () => call("save_settings", { value: S.settings, autostart: true }, "سيبدأ مع Windows")))),
    ...(S.active ? live() : plan()),
    ...(telemetryCard() || []),
    advice.length > 0 && el("div", { class: "card only", style: "margin-top:12px" }, exp("advisor", "مستشار إعدادات اللعبة (اقتراحات بدون تعديل ملفاتك)",
      ...advice.map((a) => row(ic("gpu", "ic cacc", true), a.title, a.detail, badge("ok", a.impact))))),
    warns.length > 0 && el("h2", {}, "يستحق النظر"), ...warns.slice(0, 3).map((c) => el("div", { class: "card group" }, checkRow(c))),
    warns.length > 3 && el("div", { class: "foot" }, btn("b", null, "كل الملاحظات", () => go("tune"))),
    el("div", { class: "card only" }, exp("safe", "كيف يحمي حصن حسابك من Anti-cheat؟",
      row(ic("ok", "ic cok", true), "لا يلمس اللعبة أبداً", "لا يفتح عملية اللعبة ولا يقرأ ذاكرتها ولا يحقن فيها شيئاً. يعرف أنها تعمل من قائمة العمليات فقط."),
      row(ic("ok", "ic cok", true), "لا يقترب من Anti-cheat والمشغّلات", "EAC وBattlEye وVanguard وFACEIT وSteam وDiscord وبرامج الصوت والكرت في قائمة ممنوعة."),
      row(ic("ok", "ic cok", true), "بلا Driver وبلا صلاحيات مسؤول", "كل ما يفعله متاح في إعدادات Windows ومدير المهام."),
      row(ic("warn", "ic cwarn", true), "لا أحد يقدر يضمن 100%", "قواعد أنظمة Anti-cheat سرية وتتغير. صممنا حصن ليبقى بعيداً عن كل ما يشبه الغش.")))];
}

/* ---------- games ---------- */
const srcName = { steam: "Steam", epic: "Epic Games", gog: "GOG", xbox: "Xbox", "battle.net": "Battle.net", riot: "Riot Games", ea: "EA", ubisoft: "Ubisoft", rockstar: "Rockstar", custom: "أضفتها بنفسك", folder: "مجلد ألعاب" };
const arts = new Map();
/* Cover or icon, fetched once per game and kept for the session. */
function cover(g) {
  const pic = el("div", { class: "pic" });
  const box = el("div", { class: "cover" }, pic);
  const fill = (url) => {
    const box = pic;
    const first = g.name.trim().charAt(0).toUpperCase() || "?";
    if (!url) return box.replaceChildren(el("span", { class: "ph" }, first));
    if (url.startsWith("data:image/jpeg")) return box.replaceChildren(el("img", { class: "full", src: url, alt: "" }));
    box.replaceChildren(el("img", { class: "bg", src: url, alt: "" }), el("img", { class: "icon", src: url, alt: "" }));
  };
  if (arts.has(g.id)) fill(arts.get(g.id));
  else { invoke("game_art", { id: g.id }).catch(() => null).then((u) => { arts.set(g.id, u || null); fill(u); }); }
  if (g.running || g.starting) box.append(el("span", { class: "state badge " + (g.running ? "ok" : "") }, g.running ? "تعمل الآن" : "يبدأ…"));
  return box;
}
async function play(g) {
  try { await invoke("game_play", { id: g.id }); toast("شغّلنا " + g.name + " وفعّلنا وضع اللعب."); }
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
  const dlg = el("dialog", { class: "dlg", style: "max-width:480px;width:92%" });
  const sel = (opts, val, disabled = false) => {
    const s = el("select", { style: "padding:6px 10px;border-radius:6px;background:var(--card);color:var(--fg);border:1px solid var(--line)", disabled },
      ...opts.map(([v, t]) => { const o = el("option", { value: v }, t); if (String(v) === String(val)) o.selected = true; return o; }));
    return s;
  };
  const sPower = sel([["high_performance", "High Performance (أثناء اللعب)"], ["overlay_best", "Best Performance Overlay"], ["none", "بدون تغيير"]], p.power);
  const sPrio = sel([["default", "افتراضي"], ["above_normal", "أعلى من العادي (Above Normal)"], ["high", "عالية (High)"]], p.priority, p.monitor_only);
  const sGpu = sel([["stock", "افتراضي (Stock)"], ["quiet", "هادئ (Quiet -80%)"], ["balanced", "متوازن (Balanced)"], ["max_perf", "أقصى أداء ضمن المصنع (MaxPerf)"]], p.gpu_mode || "stock", p.monitor_only);
  const sAb = sel([["", "بدون"], ["1", "Profile 1"], ["2", "Profile 2"], ["3", "Profile 3"], ["4", "Profile 4"], ["5", "Profile 5"]], p.gpu_profile ?? "", p.monitor_only);
  const sAbRes = sel([["1", "Profile 1"], ["2", "Profile 2"], ["3", "Profile 3"], ["4", "Profile 4"], ["5", "Profile 5"]], p.afterburner_restore_slot || 1, p.monitor_only);
  const iFan = el("input", { type: "text", value: p.fan_profile || "", placeholder: "مثلاً: Gaming.json", style: "padding:6px 10px;border-radius:6px;background:var(--card);color:var(--fg);border:1px solid var(--line);width:150px" });
  let throttleBg = p.throttle_bg !== false;
  const r = p.last_report;
  const repLine = r ? [
    `المدة ${Math.round((r.duration_s || 0) / 60)} د`,
    r.avg_fps != null && `متوسط ${r.avg_fps.toFixed(0)} FPS`,
    r.low_1_pct_fps != null && `1% Low: ${r.low_1_pct_fps.toFixed(0)}`,
    r.max_gpu_temp_c != null && `أعلى حرارة كرت ${r.max_gpu_temp_c}°C`,
  ].filter(Boolean).join(" · ") : null;

  dlg.append(
    el("div", { class: "t1", dir: "auto", style: "margin-bottom:4px" }, "بروفايل اللعبة: " + g.name),
    p.monitor_only && el("div", { class: "sub", style: "color:var(--warn);margin-bottom:8px" }, "تم اكتشاف Anti-Cheat — وضع المراقبة فقط مفعّل تلقائياً لحماية حسابك."),
    repLine && el("div", { class: "sub", style: "margin-bottom:10px" }, "آخر جلسة: " + repLine),
    group(
      row("power", "خطة الطاقة أثناء اللعب", null, sPower),
      row("gauge", "أولوية اللعبة", p.monitor_only ? "مغلق لحماية Anti-Cheat" : "للألعاب الأوفلاين فقط (لا يستخدم Realtime)", sPrio),
      row("speed", "تخفيف برامج الخلفية", "EcoQoS + أولوية منخفضة للقرص والذاكرة", sw("تخفيف الخلفية", throttleBg, (v) => { throttleBg = v; })),
      row("gpu", "وضع كرت الشاشة (NVML)", "ضمن حدود الطاقة المصنعية فقط", sGpu),
      row("gpu", "بروفايل MSI Afterburner", "يُطبّق عند التشغيل ويُرجع بعد اللعب", el("div", { class: "row tight" }, sAb, el("span", { class: "sub" }, "رجوع:"), sAbRes)),
      row("speed", "بروفايل FanControl", "اسم ملف الإعداد في FanControl", iFan),
    ),
    el("div", { class: "row", style: "justify-content:flex-end;margin-top:14px;gap:8px" },
      btn("b", null, "إلغاء", () => { dlg.close(); dlg.remove(); }),
      btn("p", null, "حفظ البروفايل", async () => {
        const next = {
          monitor_only: p.monitor_only,
          priority: sPrio.value,
          power: sPower.value,
          throttle_bg: throttleBg,
          gpu_profile: sAb.value ? Number(sAb.value) : null,
          afterburner_restore_slot: Number(sAbRes.value) || 1,
          gpu_mode: sGpu.value,
          fan_profile: iFan.value.trim() || null,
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
    ["open", "فتح مجلد اللعبة", () => call("game_reveal", { id: g.id })],
    !g.custom && ["eyeoff", "إخفاء من القائمة", () => call("game_hide", { id: g.id, hidden: true }, "أُخفيت " + g.name + ". لن يتفعّل وضع اللعب معها تلقائياً.")],
    g.custom && ["del", "إزالة من القائمة", async () => { if (await ask("إزالة اللعبة؟", g.name + "\nتُزال من القائمة فقط، ولا يُحذف شيء من جهازك.", "إزالة")) call("game_remove", { path: g.id }); }, true],
  ]);
}
function tile(g) {
  const busy = g.running || g.starting;
  const more = icon("more", "خيارات " + g.name, (e) => gameMenu(g, e.currentTarget));
  const prof = icon("set", "بروفايل " + g.name, () => openProfileDialog(g));
  return el("div", { class: "tile" + (g.running ? " live" : ""), oncontextmenu: (e) => { e.preventDefault(); gameMenu(g, more); } }, cover(g),
    el("div", { class: "meta" }, el("div", { class: "name", dir: "auto", title: g.name }, g.name), el("div", { class: "sub" }, srcName[g.source] || "مجلد ألعاب"),
      el("div", { class: "acts" },
        btn("p", busy ? null : "play", g.running ? "تعمل" : g.starting ? "يبدأ…" : "تشغيل", () => play(g), { disabled: busy || !g.playable }), prof, more)));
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
    el("h2", {}, "أدوات Game Boost المتقدمة"),
    group(
      row("gpu", "كرت الشاشة (NVML)", nvmlDesc, g.nvml_available ? badge("ok", "مدعوم") : badge("off", "غير متاح")),
      row("gpu", "MSI Afterburner", abDesc, g.afterburner_path ? badge("ok", "متصل") : badge("off", "غير مثبّت")),
      row("speed", "التبريد والمراوح", fanDesc, boostTools.fancontrol_found ? badge("ok", "متصل") : badge("off", "BIOS Auto")),
      row("game", "قياس الإطارات (PresentMon)", pmDesc,
        boostTools.presentmon_found ? badge("ok", "جاهز") : btn("b", "open", "فتح مجلد الأدوات", () => call("reveal", { path: boostTools.tools_dir }))),
    ),
    el("div", { class: "card only", style: "margin-top:12px" }, exp("ablab", "مختبر A/B (تحقق إحصائي قبل وبعد — 3 قياسات)",
      el("div", { style: "padding:12px 16px;display:grid;gap:8px" },
        el("div", { class: "sub" }, "أدخل 3 قياسات قبل التعديل و3 بعد التعديل؛ يُبقي حصن الخيار فقط إذا كان التحسّن أكبر من تذبذب القياس."),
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

function tune() {
  const head = el("h1", { class: "top" }, "التحسينات");
  if (!facts || !tw) return [head, el("div", { class: "prog" })];
  const [list, changed] = tw;
  return [head, ...builtInGpuSection(), ...builtInBoardFansSection(), ...boostToolsSection(),
    el("div", { class: "h2" }, el("h2", {}, "فحص الجهاز"), icon("scan", "فحص من جديد", async () => { facts = await invoke("diagnose"); boostTools = await invoke("boost_tools_status").catch(() => boostTools); refresh(); })),
    group(...checks().sort((a, b) => ["warn", "info", "ok"].indexOf(a[0]) - ["warn", "info", "ok"].indexOf(b[0])).map(checkRow)),
    ...cleanSection(),
    el("h2", {}, "إعدادات دائمة"),
    el("div", { class: "sub", style: "margin:-4px 0 8px" }, "كلها من إعدادات Windows نفسها ولحسابك فقط. نحفظ القيمة الأصلية قبل أي تغيير."),
    group(...list.map((t) => { const [g, n, d] = tweakText[t.id]; return row(g, n, d, sw(n, t.on, (v) => call("tweak_set", { id: t.id, on: v }))); })),
    el("div", { class: "foot" }, btn("b", "undo", "استرجاع القيم الأصلية", async () => { if (await ask("استرجاع القيم الأصلية؟", "نعيد كل إعداد غيّره حصن إلى ما كان عليه قبله.", "استرجاع")) call("tweaks_restore", {}, "أُعيدت القيم الأصلية"); }, { disabled: !changed })),
    el("div", { class: "card only" }, exp("not", "ما لا يفعله حصن، ولماذا",
      row(ic("bad", "ic cdim"), "لا يغلق برامجك ولا يوقفها", "يخففها فقط، فلا تضيع رسالة أو ملف لم يُحفظ."),
      row(ic("bad", "ic cdim"), "لا يعطّل الحماية أو التحديثات", "Defender وMemory Integrity وSecure Boot تبقى كما هي، وبعض الألعاب تشترطها."),
      row(ic("bad", "ic cdim"), "لا «منظف رام» ولا تعديلات شبكة وخدمات بالجملة", "أغلبها بلا فائدة مثبتة، وبعضها يضر الثبات."),
      row(ic("bad", "ic cdim"), "لا يعد بأرقام FPS", "المكسب الحقيقي في ثبات الإطارات، وأوضح على الأجهزة المزدحمة بالبرامج.")))];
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
    el("div", { class: "sub", style: "margin-top:8px" }, "لا نلمس أبداً: اللعبة (مع Anti-cheat)، المشغّلات، Discord والصوت، التسجيل والبث، برامج كرت الشاشة، وحصن."),
    el("h2", {}, "عام"), general, foot];
}

const media = matchMedia("(prefers-color-scheme: dark)");
function theme() {
  const t = S ? S.settings.theme : "system";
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
    if (page === "tune") loads.push(invoke("tweaks_list").then((x) => (tw = x)));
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
  $("page").replaceChildren(...pages[page][2]().flat().filter(Boolean));
}

const cap = (g, t, f, c = "") => el("button", { class: "cap " + c, title: t, "aria-label": t, tabIndex: -1, onclick: f }, ic(g));
$("caps").append(cap("close", "إغلاق", () => win.close(), "x"), cap("max", "تكبير", () => win.toggleMaximize()), cap("min", "تصغير", () => win.minimize()));
window.addEventListener("blur", () => document.body.classList.add("inactive"));
window.addEventListener("focus", () => { document.body.classList.remove("inactive"); refresh(page === "home"); });
theme();
let pending = null;
window.__TAURI__.event.listen("changed", () => { if (!pending) pending = setTimeout(() => { pending = null; refresh(false); }, 400); });
setInterval(() => { if (S && page === "home" && !document.hidden && !document.querySelector("dialog[open]")) invoke("live_telemetry").then((x) => { tele = x; if (page === "home") refresh(false); }).catch(() => {}); }, 2500);
setInterval(() => { if (S && S.active && page === "home" && !document.querySelector("dialog[open]")) refresh(false); }, 30000);
go("home");
