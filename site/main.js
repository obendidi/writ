(function () {
  "use strict";

  const WRIT_KEYWORDS = new Set([
    "writ", "bind", "use", "type", "enum", "audit", "port", "state",
    "fn", "def", "law", "forall", "effects", "requires", "raises",
    "when", "ensures", "on", "raise", "examples", "where", "it",
    "result", "error", "prev", "old", "and", "or", "not", "in",
    "is", "implies", "if", "else", "for", "mut", "return", "true",
    "false", "none", "camelcase", "python", "typescript"
  ]);

  const WRIT_BUILTINS = new Set([
    "int", "float", "str", "bool", "list", "set", "map",
    "len", "sum", "min", "max", "abs", "all", "any", "sorted",
    "reversed", "range", "enumerate", "zip", "count", "unique",
    "is_sorted", "fold", "scan"
  ]);

  function escapeHtml(text) {
    return String(text)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");
  }

  function highlightWrit(source) {
    let out = "";
    let i = 0;
    const len = source.length;

    while (i < len) {
      const ch = source[i];

      // Comment to end of line
      if (ch === "#") {
        let end = source.indexOf("\n", i);
        if (end === -1) end = len;
        out += '<span class="tok-comment">' + escapeHtml(source.slice(i, end)) + "</span>";
        i = end;
        continue;
      }

      // String or f-string
      if (ch === '"' || (ch === "f" && source[i + 1] === '"')) {
        let j = ch === "f" ? i + 2 : i + 1;
        while (j < len && source[j] !== '"' && source[j] !== "\n") {
          if (source[j] === "\\") j += 2;
          else j += 1;
        }
        if (j < len && source[j] === '"') j += 1;
        out += '<span class="tok-str">' + escapeHtml(source.slice(i, j)) + "</span>";
        i = j;
        continue;
      }

      // Number literal
      if (/[0-9]/.test(ch) && (i === 0 || !/[A-Za-z0-9_]/.test(source[i - 1]))) {
        let j = i + 1;
        while (j < len && /[0-9_.]/.test(source[j])) j += 1;
        out += '<span class="tok-num">' + escapeHtml(source.slice(i, j)) + "</span>";
        i = j;
        continue;
      }

      // Identifier / keyword / type
      if (/[A-Za-z_]/.test(ch)) {
        let j = i + 1;
        while (j < len && /[A-Za-z0-9_]/.test(source[j])) j += 1;
        const word = source.slice(i, j);
        if (WRIT_KEYWORDS.has(word)) {
          out += '<span class="tok-kw">' + escapeHtml(word) + "</span>";
        } else if (/^[A-Z][A-Za-z0-9_]*$/.test(word)) {
          out += '<span class="tok-type">' + escapeHtml(word) + "</span>";
        } else if (WRIT_BUILTINS.has(word)) {
          out += '<span class="tok-builtin">' + escapeHtml(word) + "</span>";
        } else {
          out += escapeHtml(word);
        }
        i = j;
        continue;
      }

      out += escapeHtml(ch);
      i += 1;
    }

    return out;
  }

  function highlightCli(source) {
    return source
      .split("\n")
      .map(function (line) {
        const esc = escapeHtml(line);
        if (/^\s*FAIL\b/.test(line) || /^writ verify: FAILED/.test(line)) {
          return esc
            .replace(/\b(FAIL|FAILED)\b/g, '<span class="cli-fail">$1</span>')
            .replace(/\b(V_[A-Z_]+)\b/g, '<span class="cli-fail">$1</span>');
        }
        if (/^E_[A-Z_]+:/.test(line)) {
          return esc.replace(/^(E_[A-Z_]+:)/, '<span class="cli-fail">$1</span>');
        }
        if (/^Gap\s+/.test(line)) {
          return esc.replace(/^(Gap\s+\S+)/, '<span class="cli-accent">$1</span>');
        }
        if (/^\s{2}[AB]:\s/.test(line)) {
          return esc
            .replace(/^(\s{2})([AB]:)/, '$1<span class="cli-accent">$2</span>')
            .replace(/(\[[^\]]+\])$/, '<span class="cli-dim">$1</span>');
        }
        if (/^\s+(call|observed|contract|trace|adds|answer with):/.test(line)) {
          return esc.replace(
            /^(\s+)(call|observed|contract|trace|adds|answer with)(:)/,
            '$1<span class="cli-dim">$2$3</span>'
          );
        }
        if (/^warnings:/.test(line) || /^\s+seal:/.test(line)) {
          return '<span class="cli-warn">' + esc + "</span>";
        }
        if (/^writ gaps:/.test(line)) {
          return esc.replace(/^(writ gaps:)/, '<span class="cli-accent">$1</span>');
        }
        if (/^\$\s/.test(line)) {
          return esc.replace(/^(\$\s)/, '<span class="cli-dim">$1</span>');
        }
        if (/^\s*#/.test(line)) {
          return '<span class="tok-comment">' + esc + "</span>";
        }
        return esc;
      })
      .join("\n");
  }

  function applySyntaxHighlighting() {
    document.querySelectorAll("code.lang-writ").forEach(function (el) {
      el.innerHTML = highlightWrit(el.textContent || "");
    });
    document.querySelectorAll("code.lang-cli").forEach(function (el) {
      el.innerHTML = highlightCli(el.textContent || "");
    });
  }

  // Theme toggle
  function initThemeToggle() {
    const btn = document.getElementById("theme-toggle");
    if (!btn) return;

    const root = document.documentElement;
    const mq = window.matchMedia ? window.matchMedia("(prefers-color-scheme: dark)") : null;

    function effectiveTheme() {
      const explicit = root.getAttribute("data-theme");
      if (explicit === "dark" || explicit === "light") return explicit;
      return mq && mq.matches ? "dark" : "light";
    }

    function syncButton() {
      const current = effectiveTheme();
      const next = current === "dark" ? "light" : "dark";
      btn.textContent = next === "dark" ? "Dark theme" : "Light theme";
      btn.setAttribute("aria-pressed", String(current === "dark"));
      btn.setAttribute("aria-label", "Switch to " + next + " theme");
    }

    btn.addEventListener("click", function () {
      const next = effectiveTheme() === "dark" ? "light" : "dark";
      root.setAttribute("data-theme", next);
      try {
        localStorage.setItem("writ-theme", next);
      } catch (_) {
        // Storage unavailable; keep in-memory state.
      }
      syncButton();
    });

    if (mq && mq.addEventListener) {
      mq.addEventListener("change", function () {
        if (!root.getAttribute("data-theme")) syncButton();
      });
    }

    syncButton();
  }

  // Copy buttons
  function initCopyButtons() {
    document.querySelectorAll("[data-copy-target]").forEach(function (btn) {
      btn.addEventListener("click", function () {
        const targetId = btn.getAttribute("data-copy-target");
        const el = targetId ? document.getElementById(targetId) : null;
        if (!el || !navigator.clipboard) return;
        const text = (el.textContent || "").trim();
        navigator.clipboard.writeText(text).then(function () {
          const prev = btn.textContent;
          btn.textContent = "Copied";
          window.setTimeout(function () {
            btn.textContent = prev;
          }, 1600);
        });
      });
    });
  }

  // Render pilot benchmark chart & table strictly from site/data.json
  function renderChart(benchmark) {
    const host = document.getElementById("pilot-chart");
    if (!host) return;

    const series = benchmark.chart_series || [];
    const maxPct = 50; // fixed 0-50% scale keeps 0%, 12.5%, 37.5% visually honest

    let lastGroup = "";
    const parts = ['<div class="bar-chart" role="list" aria-label="Silent bug rate by request style and model">'];

    series.forEach(function (item) {
      if (item.group !== lastGroup) {
        parts.push('<div class="bar-group-label">' + escapeHtml(item.group) + "</div>");
        lastGroup = item.group;
      }
      const pct = item.n > 0 ? (item.silent_bugs / item.n) * 100 : 0;
      const widthPct = Math.min(100, (pct / maxPct) * 100);
      const isZero = item.silent_bugs === 0;
      const pctLabel = pct === 0 ? "0%" : pct.toFixed(1).replace(/\.0$/, "") + "%";

      parts.push(
        '<div class="bar-row" role="listitem">' +
          '<div class="bar-label">' +
            '<span class="bar-model">' + escapeHtml(item.model) + "</span>" +
            '<span class="bar-sub">' + escapeHtml(item.label) + " · n=" + escapeHtml(item.n) + " · " + escapeHtml(item.date) + "</span>" +
          "</div>" +
          '<div class="bar-track" aria-hidden="true">' +
            '<div class="bar-fill ' + (isZero ? "bar-fill-zero" : "bar-fill-bug") + '" style="width:' + widthPct.toFixed(1) + '%"></div>' +
          "</div>" +
          '<div class="bar-value ' + (isZero ? "silent-zero" : "silent-nonzero") + '">' +
            escapeHtml(item.display) +
            ' <span class="bar-pct">(' + escapeHtml(pctLabel) + ")</span>" +
          "</div>" +
        "</div>"
      );
    });

    parts.push(
      '<div class="bar-axis-row" aria-hidden="true">' +
        '<div class="bar-axis">' +
          "<span>0%</span><span>25%</span><span>50% silent bugs</span>" +
        "</div>" +
      "</div>" +
      "</div>"
    );

    host.innerHTML = parts.join("");
  }

  function renderTable(benchmark) {
    const tbody = document.getElementById("pilot-table-body");
    if (!tbody) return;

    const rowsHtml = [];
    (benchmark.conditions || []).forEach(function (cond) {
      const repNote = cond.repetitions > 1 ? ", " + cond.repetitions + " reps" : "";
      rowsHtml.push(
        '<tr class="group-row">' +
          '<td colspan="5">' +
            escapeHtml(cond.title) +
            " — " + escapeHtml(cond.description) +
            ' <span class="pilot-meta">(' +
              escapeHtml(cond.label) + " · n=" + escapeHtml(cond.n) + escapeHtml(repNote) + " · " + escapeHtml(cond.date) +
            ")</span>" +
          "</td>" +
        "</tr>"
      );

      (cond.rows || []).forEach(function (row) {
        const modelText = row.rep != null ? row.model + " (rep " + row.rep + ")" : row.model;
        const passText = row.passed + "/" + row.n;
        const silentText = row.silent_bugs + "/" + row.n;
        const silentClass = row.silent_bugs > 0 ? "silent-nonzero" : "silent-zero";
        const ciHtml = row.wilson_95_ci
          ? '<span class="cell-meta">Wilson 95% ' + escapeHtml(row.wilson_95_ci) + "</span>"
          : "";
        let notesText = "None";
        if (row.silent_examples && row.silent_examples.length > 0) {
          notesText = row.silent_examples.join("; ");
        } else if (row.median_wall_s != null && row.cost_usd) {
          notesText = "0 fail, 0 tamper · median " + row.median_wall_s + " s · " + row.cost_usd + " (" + row.cost_label + ")";
        }
        const tagText = row.label + " · n=" + row.n + " · " + row.date;

        rowsHtml.push(
          "<tr>" +
            "<td><code>" + escapeHtml(modelText) + "</code></td>" +
            '<td class="num">' + escapeHtml(passText) + "</td>" +
            '<td class="num"><span class="' + silentClass + '">' + escapeHtml(silentText) + "</span>" + ciHtml + "</td>" +
            "<td>" + escapeHtml(notesText) + "</td>" +
            '<td><span class="pilot-meta">' + escapeHtml(tagText) + "</span></td>" +
          "</tr>"
        );
      });
    });

    tbody.innerHTML = rowsHtml.join("");
  }

  function applyLinksAndMeta(data) {
    if (data.meta) {
      document.querySelectorAll("[data-meta='version']").forEach(function (el) {
        el.textContent = "v" + data.meta.version;
      });
      document.querySelectorAll("[data-meta='license']").forEach(function (el) {
        el.textContent = data.meta.license;
      });
    }

    if (data.links) {
      document.querySelectorAll("[data-link]").forEach(function (el) {
        const key = el.getAttribute("data-link");
        const entry = data.links[key];
        if (!entry) return;
        el.setAttribute("href", entry.href || "#");
        if (entry.href === "#") {
          el.setAttribute("data-placeholder", "true");
          if (entry.todo) el.setAttribute("title", entry.todo);
        }
      });
    }
  }

  function loadData() {
    fetch("./data.json")
      .then(function (res) {
        if (!res.ok) throw new Error("HTTP " + res.status);
        return res.json();
      })
      .then(function (data) {
        applyLinksAndMeta(data);

        const bm = data.benchmark;
        if (!bm) return;

        const metaEl = document.getElementById("pilot-meta");
        if (metaEl) {
          metaEl.textContent = bm.status + " · " + bm.label + " · " + bm.date;
        }
        const findingEl = document.getElementById("pilot-finding");
        if (findingEl) {
          findingEl.textContent = bm.summary_finding;
        }
        const caveatEl = document.getElementById("pilot-caveat");
        if (caveatEl) {
          caveatEl.textContent = bm.sample_caveat;
        }
        const sourceEl = document.getElementById("pilot-source");
        if (sourceEl) {
          sourceEl.textContent = bm.source_note;
        }

        renderChart(bm);
        renderTable(bm);
      })
      .catch(function () {
        const host = document.getElementById("pilot-chart");
        if (host) {
          host.innerHTML =
            '<div class="data-error">Could not load <code>data.json</code>. Serve this directory over HTTP (for example, <code>python3 -m http.server</code>) to display pilot measurements.</div>';
        }
      });
  }

  applySyntaxHighlighting();
  initThemeToggle();
  initCopyButtons();
  loadData();
})();
