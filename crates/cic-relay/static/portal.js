// The portal's only script: copy buttons, times in the viewer's zone, and more rows on a unit
// card's seating form. Pages work without it: times then show in the admin's fixed zone, or in
// UTC with Auto, and seating forms keep their fixed rows.

// Copy buttons: <button data-copy="id-of-input">.
document.addEventListener("click", (event) => {
  const button = event.target.closest("[data-copy]");
  if (!button) return;
  const field = document.getElementById(button.dataset.copy);
  if (!field) return;
  field.select();
  const done = () => {
    const label = button.textContent;
    button.textContent = "Copied";
    setTimeout(() => { button.textContent = label; }, 1500);
  };
  if (navigator.clipboard) {
    navigator.clipboard.writeText(field.value).then(done, () => document.execCommand("copy") && done());
  } else if (document.execCommand("copy")) {
    done();
  }
});

// Times. <html data-tz="auto|Zone/Name" data-clock="24|12">. Every <time datetime="...Z"> is
// rewritten as "22 Nov 2026, 16:35 MST", and an event's end, <time datetime data-from="start">,
// as "16:35", "16:35 next day" or "16:35 on 24 Nov"; with Auto, datetime-local inputs carrying
// data-utc are moved into the browser's zone, and forms send that zone in their hidden tz field.
(() => {
  const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
  const root = document.documentElement;
  const fixed = root.dataset.tz && root.dataset.tz !== "auto" ? root.dataset.tz : "";
  const hour12 = root.dataset.clock === "12";
  let browser = "";
  try {
    browser = Intl.DateTimeFormat().resolvedOptions().timeZone || "";
  } catch (_) { /* no Intl: leave the fallbacks */ }
  const zone = fixed || browser;
  if (!zone) return;

  const parts = (date, options) => {
    const out = {};
    for (const p of new Intl.DateTimeFormat("en-GB", { timeZone: zone, ...options }).formatToParts(date)) {
      out[p.type] = p.value;
    }
    return out;
  };

  // US locales name US zones (MST), British ones name European zones (CET, BST); otherwise
  // the GMT offset.
  const zoneName = (date) => {
    const names = ["en-US", "en-GB"].map((locale) => {
      try {
        return new Intl.DateTimeFormat(locale, { timeZone: zone, timeZoneName: "short" })
          .formatToParts(date).find((p) => p.type === "timeZoneName")?.value;
      } catch (_) {
        return undefined;
      }
    });
    return names.find((n) => n && !/^(GMT|UTC)[+-]/.test(n)) || names.find(Boolean) || zone;
  };

  const local = (date) => {
    const p = parts(date, {
      day: "numeric", month: "numeric", year: "numeric",
      hour: hour12 ? "numeric" : "2-digit", minute: "2-digit", hourCycle: hour12 ? "h12" : "h23",
    });
    const period = hour12 ? ` ${(p.dayPeriod || "").toLowerCase()}` : "";
    return { ...p, time: `${p.hour}:${p.minute}${period}`, day: Number(p.day), month: Number(p.month) };
  };

  const show = (date) => {
    const p = local(date);
    return `${p.day} ${MONTHS[p.month - 1]} ${p.year}, ${p.time} ${zoneName(date)}`;
  };

  const showEnd = (end, start) => {
    const e = local(end);
    const s = local(start);
    const same = (y, m, d) => e.year === String(y) && e.month === m && e.day === d;
    if (same(s.year, s.month, s.day)) return e.time;
    const next = new Date(Date.UTC(Number(s.year), s.month - 1, s.day + 1));
    if (same(next.getUTCFullYear(), next.getUTCMonth() + 1, next.getUTCDate())) return `${e.time} next day`;
    return `${e.time} on ${e.day} ${MONTHS[e.month - 1]}`;
  };

  const inputValue = (date) => {
    const p = parts(date, {
      day: "2-digit", month: "2-digit", year: "numeric", hour: "2-digit", minute: "2-digit", hourCycle: "h23",
    });
    return `${p.year}-${p.month}-${p.day}T${p.hour}:${p.minute}`;
  };

  try {
    for (const el of document.querySelectorAll("time[datetime]")) {
      const date = new Date(el.getAttribute("datetime"));
      if (Number.isNaN(date.getTime())) continue;
      const from = el.dataset.from ? new Date(el.dataset.from) : null;
      el.textContent = from && !Number.isNaN(from.getTime()) ? showEnd(date, from) : show(date);
    }
    for (const el of document.querySelectorAll("[data-browser-zone]")) el.textContent = browser || "no zone";
    if (fixed || !browser) return;
    for (const el of document.querySelectorAll("input[data-browser-tz]")) el.value = browser;
    for (const el of document.querySelectorAll("input[data-utc]")) {
      const date = new Date(el.dataset.utc);
      if (!Number.isNaN(date.getTime())) el.value = inputValue(date);
    }
    for (const el of document.querySelectorAll("[data-zone-label]")) el.textContent = `(${browser})`;
    for (const el of document.querySelectorAll("[data-nojs]")) el.remove();
  } catch (_) {
    // A zone this browser does not know: the server's fallbacks stay.
  }
})();

// Seating forms: "Add another" copies the last row, empty, as user_N and place_N.
for (const button of document.querySelectorAll("[data-add-row]")) {
  const max = Number(button.dataset.addRow);
  const form = button.closest("form");
  button.hidden = false;
  button.addEventListener("click", () => {
    const rows = form.querySelectorAll("[data-row]");
    if (rows.length >= max) return;
    const row = rows[rows.length - 1].cloneNode(true);
    for (const select of row.querySelectorAll("select")) {
      select.name = select.name.replace(/_\d+$/, `_${rows.length}`);
      select.selectedIndex = 0;
    }
    rows[rows.length - 1].after(row);
    if (rows.length + 1 >= max) button.hidden = true;
  });
}
