// Éditeur : boutons d'insertion au curseur ; import : le fichier choisi est lu ici et envoyé
// comme texte (le serveur le vérifie), le nom est proposé d'après le fichier.
(function () {
  "use strict";
  var area = document.querySelector(".md-text");
  document.querySelectorAll(".md-insert").forEach(function (btn) {
    btn.addEventListener("click", function () {
      if (!area) return;
      var text = btn.getAttribute("data-text") || "";
      var lineStart = btn.getAttribute("data-line") === "true";
      var back = Number(btn.getAttribute("data-back") || 0);
      var pos = area.selectionStart || 0;
      var before = area.value.slice(0, pos);
      var piece = lineStart && before.length > 0 && !before.endsWith("\n") ? "\n" + text : text;
      area.value = before + piece + area.value.slice(area.selectionEnd || pos);
      var cursor = pos + piece.length - back;
      area.focus();
      area.setSelectionRange(cursor, cursor);
      area.dispatchEvent(new Event("input"));
    });
  });
  document.querySelectorAll(".import-form").forEach(function (form) {
    var file = form.querySelector(".import-file");
    var text = form.querySelector("textarea[name=text]");
    var name = form.querySelector("input[name=name]");
    if (!file || !text) return;
    file.addEventListener("change", function () {
      var f = file.files && file.files[0];
      if (!f) return;
      if (name && !name.value) name.value = f.name.replace(/\.(md|markdown|txt)$/i, "");
      var reader = new FileReader();
      reader.onload = function () { text.value = String(reader.result || ""); };
      reader.readAsText(f);
    });
  });
})();

// Liste des personnes à inviter : la recherche masque les rangées qui ne correspondent pas.
(function () {
  "use strict";
  document.querySelectorAll(".picker").forEach(function (picker) {
    var filter = picker.querySelector(".picker-filter");
    if (!filter) return;
    filter.addEventListener("input", function () {
      var q = filter.value.trim().toLowerCase();
      picker.querySelectorAll(".picker-list li").forEach(function (li) {
        li.hidden = q !== "" && (li.getAttribute("data-name") || "").indexOf(q) < 0;
      });
    });
    // Entrée dans la recherche : ne pas envoyer le formulaire par erreur.
    filter.addEventListener("keydown", function (e) {
      if (e.key === "Enter") e.preventDefault();
    });
  });
})();

// Éditeur de modèle : le Markdown est coloré dans un calque <pre> derrière la zone de texte
// (même défilement, même police). Rien n'est inséré comme HTML : des nœuds texte seulement.
(function () {
  "use strict";
  var area = document.querySelector(".md-text");
  var layer = document.querySelector(".md-layer");
  if (!area || !layer) return;
  var BOX = { " ": "todo", "x": "done", "X": "done", "En cours": "progress", "Validé": "done", "Annulé": "cancel", "~": "progress", "-": "cancel", "OK": "ok", "Pas OK": "nok", "KO": "nok", "Oui": "ok", "Non": "nok", "Yes": "ok", "No": "nok", "Ja": "ok", "Nein": "nok" };
  function span(cls, text) {
    var s = document.createElement("span");
    s.className = cls;
    s.textContent = text;
    return s;
  }
  function line(text, inCode) {
    var frag = document.createDocumentFragment();
    if (inCode || /^\s*(```|~~~)/.test(text)) { frag.appendChild(span("md-code", text)); return frag; }
    var noprint = "";
    var m = text.match(/^(.*?)(\s*<!-- noprint -->\s*)$/);
    if (m) { text = m[1]; noprint = m[2]; }
    var h = text.match(/^(\s*#{1,6}\s)(.*)$/);
    var b = text.match(/^(\s*[-*+]\s)(\[[^\]]*\]|\([^)]*\))?(.*)$/);
    if (/^\s*(---|\*\*\*)\s*$/.test(text)) {
      frag.appendChild(span("md-rule", text));
    } else if (/^\s*\|/.test(text)) {
      frag.appendChild(span("md-table", text));
    } else if (h) {
      frag.appendChild(span("md-mark", h[1]));
      frag.appendChild(span("md-heading", h[2]));
    } else if (b) {
      frag.appendChild(span("md-bullet", b[1]));
      var rest = b[3];
      if (b[2]) {
        var inner = b[2].slice(1, -1);
        frag.appendChild(span("md-box s-" + (BOX[inner] || "todo"), b[2]));
      }
      var n = rest.match(/^(.*?)(\{[^}]*\})\s*$/);
      if (n) {
        frag.appendChild(span("md-label", n[1]));
        frag.appendChild(span("md-note", n[2]));
      } else {
        frag.appendChild(span("md-label", rest));
      }
    } else {
      frag.appendChild(document.createTextNode(text));
    }
    if (noprint) frag.appendChild(span("md-noprint", noprint));
    return frag;
  }
  function paint() {
    while (layer.firstChild) layer.removeChild(layer.firstChild);
    var inCode = false;
    area.value.split("\n").forEach(function (t, i) {
      if (i > 0) layer.appendChild(document.createTextNode("\n"));
      var fence = /^\s*(```|~~~)/.test(t);
      layer.appendChild(line(t, inCode && !fence));
      if (fence) inCode = !inCode;
    });
    // Une ligne finale vide garde la même hauteur que la zone de texte.
    layer.appendChild(document.createTextNode("\n"));
    sync();
  }
  function sync() {
    layer.scrollTop = area.scrollTop;
    layer.scrollLeft = area.scrollLeft;
  }
  area.addEventListener("input", paint);
  area.addEventListener("scroll", sync);
  paint();
})();

// Rusty Checklist : script de la vue web (le seul script des pages, CSP stricte).
// Le texte n'est jamais inséré comme HTML (textContent / value uniquement).
//
// La page n'écrit rien elle-même : elle envoie des **instructions** au serveur (« ligne 4 :
// Validé, je voyais À faire ») ; c'est le serveur qui les applique, sous verrou, dans l'ordre.
//
// - File d'attente gardée dans le navigateur (localStorage) : sans connexion, les
//   modifications restent sur ce poste (« N en attente ») et partent dans l'ordre au retour
//   de la connexion, même après avoir fermé la page.
// - Conflit : chaque instruction porte la valeur vue avant la modification ; si quelqu'un a
//   changé la ligne entre-temps, le serveur refuse — **le premier arrivé gagne** — et la page
//   montre qui et quelle valeur.
// - État affiché : « Enregistrement… », « Enregistré · heure », « Non enregistré » + raison.
// - Modèle : la première modification crée la copie personnelle (réponse « moved »).
(function () {
  "use strict";
  var head = document.querySelector(".listhead");
  if (!head) return;
  var path = head.getAttribute("data-path");
  var canFill = head.getAttribute("data-fill") === "true";
  var csrfMeta = document.querySelector('meta[name="csrf"]');
  var csrf = csrfMeta ? csrfMeta.getAttribute("content") : "";
  var ORDER = { task: ["todo", "progress", "done", "cancel"], choice: ["todo", "ok", "nok"] };
  // Raisons passagères : l'instruction reste en file et repart plus tard.
  var KEEP = { offline: true, locked: true, error: true, session: true };
  var statusEl = document.getElementById("status");
  var saveEl = document.getElementById("save-state");
  var historyList = document.querySelector("#history ol");
  var events = null;
  var lostTimer = null;
  var retryTimer = null;
  var retryDelay = 2000;
  var busy = false;
  var noteTimers = {};
  // Dernière valeur connue du serveur, et dernière valeur demandée ici, par ligne.
  var known = {};
  var local = {};
  var pending = [];

  function msg(kind) {
    return head.getAttribute("data-msg-" + kind) || "";
  }

  // ── File d'attente persistante ───────────────────────────────────────────────
  function storeKey() {
    return "rcl-pending:" + path;
  }
  function save() {
    try {
      if (pending.length) localStorage.setItem(storeKey(), JSON.stringify(pending));
      else localStorage.removeItem(storeKey());
    } catch (e) { /* stockage indisponible : la file reste en mémoire */ }
  }
  function load() {
    try {
      var raw = localStorage.getItem(storeKey());
      pending = raw ? JSON.parse(raw) : [];
      if (!Array.isArray(pending)) pending = [];
    } catch (e) { pending = []; }
  }

  // ── Affichage de l'état ──────────────────────────────────────────────────────
  function showStatus(kind, text) {
    if (!statusEl) return;
    statusEl.textContent = text || msg(kind);
    statusEl.className = "status " + kind;
    statusEl.hidden = false;
  }
  function clearStatus() {
    clearTimeout(lostTimer);
    lostTimer = null;
    if (statusEl) statusEl.hidden = true;
  }
  function connectionLost() {
    if (lostTimer) return;
    lostTimer = setTimeout(function () { showStatus("offline"); }, 4000);
  }
  function saveState(kind) {
    if (!saveEl) return;
    var text = msg(kind);
    if (kind === "saved") {
      var d = new Date();
      text += " · " + ("0" + d.getHours()).slice(-2) + ":" + ("0" + d.getMinutes()).slice(-2) + ":" + ("0" + d.getSeconds()).slice(-2);
    }
    if (kind === "pending") text = text.replace("{n}", String(pending.length));
    saveEl.textContent = text;
    saveEl.className = "save-state " + kind;
  }

  // ── Lignes de la page ────────────────────────────────────────────────────────
  function row(line) {
    return document.querySelector('.item[data-line="' + Number(line) + '"]');
  }
  function shown(line) {
    var el = row(line);
    if (!el) return null;
    var note = el.querySelector(".note");
    return { state: el.getAttribute("data-state"), note: note ? note.value : "" };
  }
  function paint(line, state, note) {
    var el = row(line);
    if (!el) return;
    if (state) {
      el.setAttribute("data-state", state);
      var box = el.querySelector(".box");
      if (box) box.setAttribute("data-state", state);
    }
    var input = el.querySelector(".note");
    if (input && note !== undefined && document.activeElement !== input) input.value = note;
  }
  // Valeur du serveur reçue (réponse, autre personne, conflit).
  function apply(change) {
    known[change.line] = { state: change.state, note: change.note };
    // Une instruction de cette ligne encore en file garde l'affichage de ce qu'on a demandé.
    if (!pending.some(function (op) { return op.line === change.line; })) {
      delete local[change.line];
      paint(change.line, change.state, change.note);
    }
  }
  // Ce que la personne voit pour la ligne (sa dernière demande, sinon le serveur).
  function base(line) {
    return local[line] || known[line] || shown(line) || { state: "todo", note: "" };
  }

  // ── Envoi des instructions, une à la fois, dans l'ordre ─────────────────────
  function enqueue(op) {
    pending.push(op);
    save();
    saveState("saving");
    pump();
  }

  function post(op) {
    var body = { path: path, line: op.line };
    if (op.state) { body.state = op.state; body.expect_state = op.expect_state; }
    if (op.note !== undefined) { body.note = op.note; body.expect_note = op.expect_note; }
    return fetch("/api/edit", {
      method: "POST",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json", "X-CSRF": csrf },
      body: JSON.stringify(body)
    }).then(function (r) {
      return r.json().catch(function () { return {}; }).then(function (j) {
        if (r.ok) return j;
        var reason = j && j.error ? j.error : (r.status === 401 ? "session" : r.status === 403 ? "refused" : "error");
        throw { reason: reason, body: j };
      });
    }, function () {
      throw { reason: "offline" };
    });
  }

  function pump() {
    if (busy || !pending.length) return;
    busy = true;
    var op = pending[0];
    post(op).then(function (change) {
      pending.shift();
      save();
      retryDelay = 2000;
      if (change.moved) moveTo(change.moved, change.moved_name);
      apply(change);
      addHistory(change);
      clearStatus();
      saveState(pending.length ? "pending" : "saved");
      busy = false;
      pump();
    }).catch(function (e) {
      busy = false;
      var reason = (e && e.reason) || "error";
      if (reason === "conflict") {
        // Le premier arrivé gagne : sa valeur remplace la nôtre, on passe à la suite.
        pending.shift();
        save();
        var b = e.body || {};
        delete local[op.line];
        // Les instructions suivantes de cette ligne partaient de notre valeur : abandonnées.
        pending = pending.filter(function (o) { return o.line !== op.line; });
        save();
        apply({ line: op.line, state: b.state, note: b.note });
        paint(op.line, b.state, b.note);
        showStatus("conflict", b.by ? msg("conflict-by").replace("{by}", b.by) : msg("conflict"));
        saveState(pending.length ? "pending" : "unsaved");
        pump();
        return;
      }
      if (KEEP[reason]) {
        // Gardée sur ce poste : nouvel essai plus tard (et dès le retour de la connexion).
        showStatus(reason);
        saveState("pending");
        clearTimeout(retryTimer);
        retryTimer = setTimeout(pump, retryDelay);
        retryDelay = Math.min(retryDelay * 2, 30000);
        return;
      }
      // Refus définitif (droit, liste supprimée ou changée, écriture refusée, disque plein).
      pending.shift();
      save();
      delete local[op.line];
      var k = known[op.line];
      if (k) paint(op.line, k.state, k.note);
      showStatus(reason);
      saveState("unsaved");
      pump();
    });
  }

  // Adresse d'une liste (chaque segment encodé, « ~ » gardé).
  function listUrl(p) {
    return "/l/" + p.split("/").map(function (s) { return s === "~" ? s : encodeURIComponent(s); }).join("/");
  }

  // La copie personnelle vient d'être créée : la page la suit (adresse, bandeau, file, direct)
  // et propose de nommer cette nouvelle checklist de travail.
  function moveTo(copy, name) {
    try { localStorage.removeItem(storeKey()); } catch (e) { /* rien */ }
    path = copy;
    save();
    head.setAttribute("data-path", copy);
    head.setAttribute("data-copy", "false");
    if (window.history && history.replaceState) history.replaceState(null, "", listUrl(copy));
    var explain = head.querySelector(".explain");
    if (explain) explain.textContent = head.getAttribute("data-copied");
    var badge = head.querySelector(".badge");
    if (badge) {
      badge.className = "badge mine";
      badge.textContent = head.getAttribute("data-badge");
    }
    ["/api/use", "/api/share"].forEach(function (a) {
      var f = head.querySelector('form[action="' + a + '"]');
      if (f) f.remove();
    });
    askName(copy, name || "");
    listen();
  }

  // Nommer la checklist de travail tout juste créée (le nom proposé : modèle + date).
  function askName(copy, name) {
    var form = document.getElementById("rename-new");
    if (!form) return;
    var input = form.querySelector('input[name="name"]');
    input.value = name;
    form.hidden = false;
    input.focus();
    input.select();
    var keep = form.querySelector("[data-keep]");
    if (keep) keep.addEventListener("click", function () { form.hidden = true; });
    form.addEventListener("submit", function (ev) {
      ev.preventDefault();
      var wanted = input.value.trim();
      if (!wanted) return;
      var body = new URLSearchParams();
      body.set("csrf", csrf);
      body.set("path", copy);
      body.set("name", wanted);
      fetch("/api/rename", { method: "POST", credentials: "same-origin", headers: { "Content-Type": "application/x-www-form-urlencoded" }, body: body.toString() })
        .then(function (r) {
          if (!r.ok) throw new Error(String(r.status));
          form.hidden = true;
          var line = head.querySelector(".list-name strong");
          if (!line) {
            var p = document.createElement("p");
            p.className = "list-name";
            line = document.createElement("strong");
            p.appendChild(line);
            head.insertBefore(p, head.firstChild);
          }
          line.textContent = wanted;
          document.title = wanted;
        })
        .catch(function () { saveState("unsaved"); });
    });
  }

  // ── Historique en direct (listes partagées) ─────────────────────────────────
  var names = {};
  (head.getAttribute("data-state-names") || "").split("|").forEach(function (pair) {
    var i = pair.indexOf("=");
    if (i > 0) names[pair.slice(0, i)] = pair.slice(i + 1);
  });
  var lastSeen = {};
  function addHistory(change) {
    if (!historyList || !change.by) return;
    var before = lastSeen[change.line];
    lastSeen[change.line] = { state: change.state, note: change.note };
    if (before && before.state === change.state && before.note === change.note) return;
    var empty = historyList.querySelector(".empty");
    if (empty) empty.remove();
    var li = document.createElement("li");
    var t = document.createElement("time");
    var d = new Date((change.at || 0) * 1000);
    t.textContent = d.toISOString().slice(0, 16).replace("T", " ") + " UTC";
    var who = document.createElement("strong");
    who.textContent = change.by;
    var label = document.createElement("span");
    label.className = "label";
    label.textContent = change.label || "";
    var what = names[change.state] || change.state;
    if (change.note) what += " · " + (head.getAttribute("data-note-word") || "") + " « " + change.note + " »";
    li.appendChild(t);
    li.appendChild(document.createTextNode(" "));
    li.appendChild(who);
    li.appendChild(document.createTextNode(" · "));
    li.appendChild(label);
    li.appendChild(document.createTextNode(" · → " + what));
    historyList.insertBefore(li, historyList.firstChild);
  }

  // ── Saisie ───────────────────────────────────────────────────────────────────
  function noteOp(line, input) {
    var b = base(line);
    if (b.note === input.value) return;
    local[line] = { state: b.state, note: input.value };
    enqueue({ line: Number(line), note: input.value, expect_note: b.note });
  }

  if (canFill) {
    document.querySelectorAll(".item").forEach(function (el) {
      var line = Number(el.getAttribute("data-line"));
      var s = shown(line);
      if (s) known[line] = s;
    });
    document.querySelectorAll(".item .box").forEach(function (box) {
      box.addEventListener("click", function () {
        var el = box.closest(".item");
        var line = Number(el.getAttribute("data-line"));
        var kind = el.classList.contains("choice") ? "choice" : "task";
        var order = ORDER[kind];
        var b = base(line);
        var next = order[(order.indexOf(b.state) + 1) % order.length];
        local[line] = { state: next, note: b.note };
        paint(line, next);
        enqueue({ line: line, state: next, expect_state: b.state });
      });
    });
    // Champ « images à joindre » : envoi des images choisies (ou déposées sur la ligne),
    // retrait d'une image ; la valeur (images en Markdown) est enregistrée comme une note.
    function imageMarkdown(figs) {
      return figs.map(function (f) {
        var alt = (f.getAttribute("data-alt") || "").replace(/[\[\]\r\n]/g, " ").trim();
        return "![" + alt + "](" + f.getAttribute("data-src") + ")";
      }).join(" ");
    }
    function figureFor(src, alt) {
      var url = "/api/image?path=" + encodeURIComponent(path) + "&src=" + encodeURIComponent(src);
      var fig = document.createElement("figure");
      fig.setAttribute("data-src", src);
      fig.setAttribute("data-alt", alt);
      var a = document.createElement("a"); a.href = url; a.target = "_blank"; a.rel = "noopener";
      var img = document.createElement("img"); img.src = url; img.alt = alt; img.loading = "lazy";
      a.appendChild(img); fig.appendChild(a);
      var cap = document.createElement("figcaption"); cap.textContent = alt || src.split("/").pop();
      fig.appendChild(cap);
      var rm = document.createElement("button"); rm.type = "button"; rm.className = "img-rm"; rm.textContent = "×";
      fig.appendChild(rm);
      return fig;
    }
    function syncImages(item) {
      var input = item.querySelector(".note");
      input.value = imageMarkdown(Array.prototype.slice.call(item.querySelectorAll(".imgs figure")));
      noteOp(item.getAttribute("data-line"), input);
    }
    // Envoi par morceaux (même règle que le programme) : chaque morceau passe dans le délai
    // d'une requête, une coupure est reprise là où le serveur s'est arrêté, « Annuler » efface
    // l'envoi en cours. Le nom (empreinte du contenu, comme le serveur) sert de clé de reprise.
    var CHUNK = 192 * 1024;
    function imageName(b) {
      var ext = null;
      if (b[0] === 0x89 && b[1] === 0x50 && b[2] === 0x4E && b[3] === 0x47 && b[4] === 0x0D && b[5] === 0x0A && b[6] === 0x1A && b[7] === 0x0A) ext = "png";
      else if (b[0] === 0xFF && b[1] === 0xD8 && b[2] === 0xFF) ext = "jpg";
      else if (b[0] === 0x47 && b[1] === 0x49 && b[2] === 0x46 && b[3] === 0x38 && (b[4] === 0x37 || b[4] === 0x39) && b[5] === 0x61) ext = "gif";
      else if (b.length > 12 && b[0] === 0x52 && b[1] === 0x49 && b[2] === 0x46 && b[3] === 0x46 && b[8] === 0x57 && b[9] === 0x45 && b[10] === 0x42 && b[11] === 0x50) ext = "webp";
      if (!ext) return null;
      // FNV-1a 64 bits, comme `images::file_name`.
      var h = 0xcbf29ce484222325n, p = 0x100000001b3n, m = 0xffffffffffffffffn;
      for (var i = 0; i < b.length; i++) { h ^= BigInt(b[i]); h = (h * p) & m; }
      return h.toString(16).padStart(16, "0") + (b.length >>> 0).toString(16).padStart(8, "0") + "." + ext;
    }
    function sleep(ms) { return new Promise(function (r) { setTimeout(r, ms); }); }
    function sendImage(file, onProgress, isCancelled) {
      return file.arrayBuffer().then(function (ab) {
        var bytes = new Uint8Array(ab);
        var name = imageName(bytes);
        if (!name) throw new Error("PNG, JPEG, GIF, WebP");
        var q = "/api/image/part?path=" + encodeURIComponent(path) + "&name=" + name;
        var status = function () { return fetch(q, { credentials: "same-origin" }).then(function (r) { if (!r.ok) throw new Error(r.status); return r.json(); }); };
        var failures = 0;
        function step(st) {
          if (st.src) { onProgress(bytes.length, bytes.length); return st.src; }
          var off = Math.min(st.received || 0, bytes.length);
          onProgress(off, bytes.length);
          if (isCancelled()) {
            return fetch(q + "&cancel=1", { method: "POST", credentials: "same-origin", headers: { "X-CSRF": csrf } }).then(function () { throw new Error("cancelled"); });
          }
          return fetch(q + "&offset=" + off + "&total=" + bytes.length, { method: "POST", credentials: "same-origin", headers: { "X-CSRF": csrf }, body: bytes.slice(off, off + CHUNK) })
            .then(function (r) { if (!r.ok) { var e = new Error(r.status); e.refused = r.status < 500; throw e; } return r.json(); })
            .then(function (next) { failures = 0; return step(next); }, function (e) {
              // Refus du serveur (droits, format) : arrêt ; coupure : on reprend.
              if (e.refused || ++failures > 6) throw e;
              return sleep(1000 * Math.pow(2, Math.min(failures, 4))).then(status).then(step, function () { return step(st); });
            });
        }
        return status().then(step);
      });
    }
    function uploadImages(item, files) {
      var box = item.querySelector(".imgs");
      if (!box) return;
      saveState("saving");
      // Progression et « Annuler » sur la ligne du champ.
      var bar = document.createElement("div");
      bar.className = "upload-bar";
      var meter = document.createElement("progress"); meter.max = 1; meter.value = 0;
      var label = document.createElement("span");
      var stop = document.createElement("button"); stop.type = "button"; stop.textContent = head.getAttribute("data-msg-cancel") || "×";
      var cancelled = false;
      stop.addEventListener("click", function () { cancelled = true; });
      bar.appendChild(meter); bar.appendChild(label); bar.appendChild(stop);
      item.appendChild(bar);
      var list = Array.prototype.slice.call(files);
      var errors = [];
      list.reduce(function (chain, file, k) {
        return chain.then(function () {
          if (cancelled) return;
          return sendImage(file, function (done, total) {
            meter.value = total ? done / total : 0;
            label.textContent = (k + 1) + "/" + list.length + " " + file.name + " " + Math.round(100 * (total ? done / total : 0)) + " %";
          }, function () { return cancelled; }).then(function (src) {
            if (!box.querySelector('figure[data-src="' + src + '"]')) {
              box.appendChild(figureFor(src, (file.name || "").replace(/\.[^.]+$/, "")));
            }
          }, function (e) {
            // Fichier illisible (déplacé, supprimé) ou refusé : signalé, les autres continuent.
            if (e.message !== "cancelled") errors.push(file.name + " : " + e.message);
          });
        });
      }, Promise.resolve()).then(function () {
        bar.remove();
        syncImages(item);
        if (errors.length) { saveState("unsaved"); showStatus("error", head.getAttribute("data-msg-error") + " (" + errors.join(" ; ") + ")"); }
      });
    }
    document.querySelectorAll(".item .imgs").forEach(function (box) {
      var item = box.closest(".item");
      var picker = item.querySelector(".upimg input");
      if (picker) picker.addEventListener("change", function () { if (picker.files.length) uploadImages(item, picker.files); picker.value = ""; });
      box.addEventListener("click", function (e) {
        var rm = e.target.closest(".img-rm");
        if (!rm) return;
        e.preventDefault();
        rm.closest("figure").remove();
        syncImages(item);
      });
      item.addEventListener("dragover", function (e) { e.preventDefault(); item.classList.add("drop-target"); });
      item.addEventListener("dragleave", function () { item.classList.remove("drop-target"); });
      item.addEventListener("drop", function (e) {
        e.preventDefault();
        item.classList.remove("drop-target");
        var files = Array.prototype.filter.call(e.dataTransfer.files || [], function (f) { return /^image\/(png|jpeg|gif|webp)$/.test(f.type); });
        if (files.length) uploadImages(item, files);
      });
    });
    document.querySelectorAll(".item .note").forEach(function (input) {
      var line = input.closest(".item").getAttribute("data-line");
      input.addEventListener("input", function () {
        clearTimeout(noteTimers[line]);
        saveState("saving");
        noteTimers[line] = setTimeout(function () {
          delete noteTimers[line];
          noteOp(line, input);
        }, 600);
      });
      // Quitter le champ envoie la note sans attendre.
      input.addEventListener("blur", function () {
        if (noteTimers[line]) {
          clearTimeout(noteTimers[line]);
          delete noteTimers[line];
          noteOp(line, input);
        }
      });
    });
    // Champ date : le calendrier du navigateur écrit jj.mm.aaaa dans la valeur.
    function pad2(n) { return (n.length < 2 ? "0" : "") + n; }
    function setValue(input, value) {
      input.value = value;
      input.dispatchEvent(new Event("input"));
      input.dispatchEvent(new Event("blur"));
    }
    document.querySelectorAll(".item .cal").forEach(function (btn) {
      var item = btn.closest(".item");
      var pick = item.querySelector(".cal-pick");
      var note = item.querySelector(".note");
      btn.addEventListener("click", function () {
        var m = /^(\d{1,2})[.\/](\d{1,2})[.\/](\d{4})$/.exec(note.value.trim());
        if (m) pick.value = m[3] + "-" + pad2(m[2]) + "-" + pad2(m[1]);
        if (pick.showPicker) pick.showPicker(); else pick.click();
      });
      pick.addEventListener("change", function () {
        var p = pick.value.split("-");
        if (p.length === 3) setValue(note, p[2] + "." + p[1] + "." + p[0]);
      });
    });
    // Mot de passe : masqué hors saisie ; généré avec l'aléatoire du navigateur (mêmes
    // caractères que le programme : sans 0 O o 1 l I, au moins une lettre de chaque casse,
    // un chiffre et un symbole).
    var PW = ["abcdefghijkmnpqrstuvwxyz", "ABCDEFGHJKLMNPQRSTUVWXYZ", "23456789", "!#$%&*+-=?@_"];
    function uniform(n) {
      var limit = 256 - (256 % n), b = new Uint8Array(1);
      do { crypto.getRandomValues(b); } while (b[0] >= limit);
      return b[0] % n;
    }
    // Réglages du champ (data-gen, mêmes mots que la marque du fichier) : par défaut 2 mots
    // inventés prononçables, un chiffre collé à la fin de chaque mot, séparés par « - ».
    function genSpec(text) {
      var g = { chars: false, count: 2, sep: "-", digits: true, symbols: false, upper: false };
      var words = (text || "").split(/\s+/).filter(Boolean);
      if (words.some(function (w) { return w.indexOf("chars=") === 0; })) { g = { chars: true, count: 16, sep: "", digits: true, symbols: true, upper: true }; }
      var seps = { dash: "-", space: " ", underscore: "_", dot: ".", none: "" };
      words.forEach(function (w) {
        var kv = w.split("=");
        if (kv[0] === "words" || kv[0] === "chars") { var n = parseInt(kv[1], 10); if (n > 0) g.count = g.chars ? Math.min(Math.max(n, 8), 64) : Math.min(n, 8); }
        else if (kv[0] === "sep" && kv[1] in seps) g.sep = seps[kv[1]];
        else if (w === "digits") g.digits = true; else if (w === "nodigits") g.digits = false;
        else if (w === "symbols") g.symbols = true; else if (w === "nosymbols") g.symbols = false;
        else if (w === "upper") g.upper = true; else if (w === "noupper") g.upper = false;
      });
      return g;
    }
    function pick(set) { return set[uniform(set.length)]; }
    function generate(spec) {
      var g = genSpec(spec);
      if (g.chars) {
        var classes = [PW[0]];
        if (g.upper) classes.push(PW[1]);
        if (g.digits) classes.push(PW[2]);
        if (g.symbols) classes.push(PW[3]);
        var all = classes.join("");
        for (;;) {
          var s = "";
          for (var i = 0; i < g.count; i++) s += pick(all);
          if (classes.every(function (c) { return s.split("").some(function (ch) { return c.indexOf(ch) >= 0; }); })) return s;
        }
      }
      var out = [];
      for (var k = 0; k < g.count; k++) {
        var w = "";
        for (var y = 0; y < 3; y++) w += pick("bcdfghjkmnprstvwz") + pick("aeiou");
        if (g.upper) w = w.charAt(0).toUpperCase() + w.slice(1);
        if (g.digits) w += pick(PW[2]);
        if (g.symbols) w += pick(PW[3]);
        out.push(w);
      }
      return out.join(g.sep);
    }
    document.querySelectorAll(".item .note[data-pw]").forEach(function (input) {
      input.addEventListener("focus", function () { input.type = "text"; });
      input.addEventListener("blur", function () { input.type = "password"; });
    });
    document.querySelectorAll(".item .gen").forEach(function (btn) {
      btn.addEventListener("click", function () { setValue(btn.closest(".item").querySelector(".note"), generate(btn.getAttribute("data-gen"))); });
    });
    document.querySelectorAll(".item .copy").forEach(function (btn) {
      btn.addEventListener("click", function () {
        var v = btn.closest(".item").querySelector(".note").value;
        if (v && navigator.clipboard) navigator.clipboard.writeText(v);
      });
    });
    // Quitter la page : les notes en cours de frappe rejoignent la file (gardée sur ce poste).
    window.addEventListener("pagehide", function () {
      Object.keys(noteTimers).forEach(function (line) {
        clearTimeout(noteTimers[line]);
        var item = row(line);
        var input = item && item.querySelector(".note");
        if (input) noteOp(line, input);
      });
      noteTimers = {};
      save();
    });
    // Retour de la connexion : la file repart tout de suite.
    window.addEventListener("online", function () {
      retryDelay = 2000;
      pump();
    });
    // Modifications laissées sur ce poste lors d'une visite précédente : synchronisées.
    load();
    if (pending.length) {
      pending.forEach(function (op) {
        local[op.line] = { state: op.state || base(op.line).state, note: op.note !== undefined ? op.note : base(op.line).note };
        paint(op.line, op.state, op.note);
      });
      saveState("pending");
      showStatus("synced", msg("synced").replace("{n}", String(pending.length)));
      pump();
    }
  }

  // ── Modifications des autres personnes, en direct ───────────────────────────
  function listen() {
    if (!window.EventSource) return;
    if (events) events.close();
    events = new EventSource("/api/events?path=" + encodeURIComponent(path));
    events.onmessage = function (e) {
      try {
        var change = JSON.parse(e.data);
        apply(change);
        addHistory(change);
      } catch (err) { /* message ignoré */ }
    };
    events.onerror = connectionLost;
    events.onopen = function () {
      clearStatus();
      if (pending.length) {
        retryDelay = 2000;
        pump();
      }
    };
  }
  listen();
})();

// Menu du clic droit sur les cartes de listes (actions selon les droits, préparées par le
// serveur) ; ouverture d'une confirmation par l'adresse (#rename, #leave, #remove).
(function () {
  "use strict";
  function closeMenus() {
    document.querySelectorAll(".ctx-menu").forEach(function (m) { m.hidden = true; });
  }
  // Carte (menu juste après elle) ou rangée de l'explorateur (menu dans sa dernière cellule).
  document.addEventListener("contextmenu", function (ev) {
    var card = ev.target.closest ? ev.target.closest("a.card.entry, tr.xentry") : null;
    var menu = !card ? null : (card.tagName === "TR" ? card.querySelector(".ctx-menu") : card.nextElementSibling);
    if (!menu || !menu.classList.contains("ctx-menu")) { closeMenus(); return; }
    ev.preventDefault();
    closeMenus();
    menu.hidden = false;
    var x = Math.min(ev.clientX, window.innerWidth - menu.offsetWidth - 8);
    var y = Math.min(ev.clientY, window.innerHeight - menu.offsetHeight - 8);
    menu.style.left = Math.max(8, x) + "px";
    menu.style.top = Math.max(8, y) + "px";
    var first = menu.querySelector("a");
    if (first) first.focus();
  });
  document.addEventListener("click", function (ev) {
    if (!ev.target.closest || !ev.target.closest(".ctx-menu")) closeMenus();
    // Rangée de l'explorateur : un clic ailleurs que sur un bouton ou un lien l'ouvre.
    var row = ev.target.closest ? ev.target.closest("tr.xentry") : null;
    if (row && row.dataset.href && !ev.target.closest("a, button, form, .ctx-menu")) window.location.href = row.dataset.href;
  });
  document.addEventListener("keydown", function (ev) { if (ev.key === "Escape") closeMenus(); });
  window.addEventListener("scroll", closeMenus, { passive: true });

  var id = location.hash ? location.hash.slice(1) : "";
  if (["rename", "leave", "remove"].indexOf(id) >= 0) {
    var box = document.getElementById(id);
    if (box && box.tagName === "DETAILS") {
      box.open = true;
      box.scrollIntoView({ block: "center" });
      var input = box.querySelector("input:not([type=hidden])");
      if (input) input.focus();
    }
  }
})();

// Glisser-déposer des fichiers Markdown sur une page de dossier (droit de créer) : chacun
// est importé comme modèle (ou liste de son espace) par le même chemin que « Importer ».
(function () {
  "use strict";
  var form = document.querySelector(".import-form");
  if (!form) return;
  var MAX = 200000;
  var overlay = document.createElement("div");
  overlay.className = "drop-overlay";
  overlay.hidden = true;
  overlay.textContent = form.getAttribute("data-drop") || "";
  document.body.appendChild(overlay);
  function hasFiles(ev) {
    return ev.dataTransfer && Array.prototype.indexOf.call(ev.dataTransfer.types || [], "Files") >= 0;
  }
  var depth = 0;
  document.addEventListener("dragenter", function (ev) { if (hasFiles(ev)) { depth++; overlay.hidden = false; } });
  document.addEventListener("dragleave", function () { depth = Math.max(0, depth - 1); if (!depth) overlay.hidden = true; });
  document.addEventListener("dragover", function (ev) { if (hasFiles(ev)) ev.preventDefault(); });
  document.addEventListener("drop", function (ev) {
    if (!hasFiles(ev)) return;
    ev.preventDefault();
    depth = 0;
    overlay.hidden = true;
    var files = Array.prototype.filter.call(ev.dataTransfer.files, function (f) { return /\.(md|markdown|txt)$/i.test(f.name); });
    if (!files.length) return;
    var csrf = form.querySelector("input[name=csrf]").value;
    var parent = form.querySelector("input[name=parent]").value;
    var ok = 0, bad = 0;
    var sendOne = function (f) {
      return new Promise(function (resolve) {
        if (f.size > MAX) { bad++; resolve(); return; }
        var reader = new FileReader();
        reader.onload = function () {
          var body = new URLSearchParams();
          body.set("csrf", csrf);
          body.set("parent", parent);
          body.set("name", f.name.replace(/\.(md|markdown|txt)$/i, ""));
          body.set("text", String(reader.result || ""));
          fetch("/api/import", { method: "POST", credentials: "same-origin", headers: { "Content-Type": "application/x-www-form-urlencoded" }, body: body.toString() })
            .then(function (r) { if (r.ok && r.url.indexOf("/l/") >= 0) ok++; else bad++; })
            .catch(function () { bad++; })
            .then(resolve);
        };
        reader.onerror = function () { bad++; resolve(); };
        reader.readAsText(f);
      });
    };
    // Un fichier après l'autre : le serveur reste peu sollicité, l'ordre est gardé.
    files.reduce(function (p, f) { return p.then(function () { return sendOne(f); }); }, Promise.resolve()).then(function () {
      var msg = (form.getAttribute("data-done") || "").replace("{n}", ok);
      if (bad) msg += " " + (form.getAttribute("data-failed") || "").replace("{n}", bad);
      try { sessionStorage.setItem("rcl-import-msg", msg); } catch (e) { /* rien */ }
      location.reload();
    });
  });
  // Bilan après le rechargement de la page.
  try {
    var last = sessionStorage.getItem("rcl-import-msg");
    if (last) {
      sessionStorage.removeItem("rcl-import-msg");
      var p = document.createElement("p");
      p.className = "msg";
      p.textContent = last;
      var main = document.querySelector("main");
      if (main) main.insertBefore(p, main.firstChild);
    }
  } catch (e) { /* rien */ }
})();

// Assistant de rédaction (page d'une liste) : conversation avec le modèle du serveur. Il
// PROPOSE seulement : chaque proposition est montrée en différence, puis appliquée sur accord
// par l'enregistrement ordinaire de la structure (/api/template, refusé si la liste a changé
// entre-temps) ; « Revenir en arrière » remet la liste d'avant de la même façon. Une nouvelle
// liste passe par l'import (/api/import, dans « Mes listes »).
// La conversation est gardée dans l'onglet (sessionStorage) : elle survit au rechargement
// qui suit l'application. Un état « en cours » est vérifié au retour sur la liste réelle.
(function () {
  "use strict";
  var box = document.getElementById("assistant");
  var toggle = document.getElementById("assistant-toggle");
  if (!box || !toggle) return;
  var csrfMeta = document.querySelector('meta[name="csrf"]');
  var csrf = csrfMeta ? csrfMeta.getAttribute("content") : "";
  var path = box.getAttribute("data-path") || "";
  var canEdit = box.getAttribute("data-edit") === "true";
  var storeKey = "rcl-assistant:" + path;
  var log = box.querySelector("[data-log]");
  var input = box.querySelector("[data-input]");
  var form = box.querySelector("[data-form]");
  var note = box.querySelector("[data-note]");
  var profile = box.querySelector("[data-profile]");
  var CONTEXT = 2;
  function norm(s) { return String(s || "").replace(/\r\n/g, "\n").replace(/\s+$/, ""); }
  var current = norm(box.querySelector("[data-md]").value);
  function tr(k) { return box.getAttribute("data-t-" + k) || k; }

  var state = { open: false, messages: [], profile: "" };
  try { state = JSON.parse(sessionStorage.getItem(storeKey)) || state; } catch (e) { /* conversation neuve */ }
  // Retour après « Appliquer » / « Revenir en arrière » : la liste réelle dit si c'est fait.
  state.messages.forEach(function (m) {
    var p = m.p;
    if (!p) return;
    if (p.state === "applying") p.state = norm(p.md) === current ? "applied" : "pending";
    if (p.state === "reverting") p.state = norm(p.before) === current ? "reverted" : "applied";
  });
  var job = null; // { id, partial }

  function save() {
    try { sessionStorage.setItem(storeKey, JSON.stringify(state)); } catch (e) { /* stockage plein */ }
  }
  function el(tag, cls, text) {
    var e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text !== undefined) e.textContent = text;
    return e;
  }
  function button(label, cls, onClick) {
    var b = el("button", cls, label);
    b.type = "button";
    b.addEventListener("click", onClick);
    return b;
  }
  function lastPending() {
    for (var i = state.messages.length - 1; i >= 0; i--) {
      var p = state.messages[i].p;
      if (p) return p.state === "pending" ? p : null;
    }
    return null;
  }
  function task() {
    var r = box.querySelector("input[name=assistant-task]:checked");
    return r && r.value === "edit" && canEdit ? "edit" : "new";
  }

  // Envoi d'un formulaire ordinaire (la page suivante est celle de la liste).
  function submit(action, fields) {
    var f = document.createElement("form");
    f.method = "post";
    f.action = action;
    Object.keys(fields).forEach(function (k) {
      var i = document.createElement("input");
      i.type = "hidden";
      i.name = k;
      i.value = fields[k];
      f.appendChild(i);
    });
    document.body.appendChild(f);
    f.submit();
  }
  function apply(p) {
    if (p.task === "new") {
      p.state = "applied";
      save();
      var title = (p.md.match(/^#\s+(.+)$/m) || [])[1] || tr("draft-title");
      submit("/api/import", { csrf: csrf, parent: "~", name: title.slice(0, 100), text: p.md });
      return;
    }
    p.state = "applying";
    p.before = current;
    save();
    submit("/api/template", { csrf: csrf, path: path, text: p.md, base: box.getAttribute("data-base") || "" });
  }
  function revert(p) {
    p.state = "reverting";
    save();
    submit("/api/template", { csrf: csrf, path: path, text: p.before, base: box.getAttribute("data-base") || "" });
  }

  // Différence : ajouts, retraits barrés ; lignes inchangées loin d'un changement repliées.
  function diffView(changes) {
    var wrap = el("div", "assistant-diff");
    var near = changes.map(function (c, i) {
      for (var j = Math.max(0, i - CONTEXT); j <= Math.min(changes.length - 1, i + CONTEXT); j++) if (changes[j].op !== "same") return true;
      return false;
    });
    var hidden = 0;
    function flush() {
      if (hidden > 0) wrap.appendChild(el("div", "muted", tr("unchanged").replace("{n}", hidden)));
      hidden = 0;
    }
    changes.forEach(function (c, i) {
      if (c.op === "same" && !near[i]) { hidden++; return; }
      flush();
      var sign = c.op === "added" ? "+ " : c.op === "removed" ? "− " : "  ";
      wrap.appendChild(el("div", "assistant-line " + c.op, sign + c.text));
    });
    flush();
    return wrap;
  }

  function render() {
    log.textContent = "";
    if (!state.messages.length && !job) log.appendChild(el("p", "muted", box.querySelector("[data-empty]") ? box.querySelector("[data-empty]").textContent : ""));
    state.messages.forEach(function (m) {
      var card = el("div", "assistant-msg " + m.who);
      card.appendChild(el("div", "muted small", m.who === "me" ? tr("me") : tr("title")));
      if (m.text) card.appendChild(el("p", "", m.text));
      var p = m.p;
      if (p) {
        if ((p.task === "edit" || p.task === "spelling") && p.changes) {
          var add = 0, rem = 0;
          p.changes.forEach(function (c) { if (c.op === "added") add++; else if (c.op === "removed") rem++; });
          if (add + rem === 0) card.appendChild(el("p", "muted", tr("no-change")));
          else {
            card.appendChild(el("p", "muted small", tr("counts").replace("{added}", add).replace("{removed}", rem)));
            card.appendChild(diffView(p.changes));
          }
        } else {
          card.appendChild(el("pre", "assistant-md", p.md));
        }
        var row = el("div", "assistant-actions");
        if (p.state === "pending") {
          row.appendChild(button(p.task === "new" ? tr("use-new") : tr("apply"), "primary", function () { apply(p); }));
          row.appendChild(button(tr("reject"), "quiet", function () { p.state = "rejected"; save(); render(); }));
        } else if (p.state === "applied") {
          row.appendChild(el("span", "ok", "✓ " + tr("applied")));
          if (p.task !== "new" && p.before !== undefined) row.appendChild(button(tr("revert"), "", function () { revert(p); }));
        } else {
          row.appendChild(el("span", "muted", tr(p.state)));
        }
        card.appendChild(row);
      }
      log.appendChild(card);
    });
    if (job) {
      var w = el("div", "assistant-msg ai");
      w.appendChild(el("p", "muted", "… " + tr("writing")));
      if (job.partial) w.appendChild(el("pre", "assistant-md", job.partial));
      w.appendChild(button(tr("stop"), "quiet", stop));
      log.appendChild(w);
    }
    note.textContent = lastPending() ? tr("refine") : "";
    form.querySelector("button").disabled = !!job;
    log.scrollTop = log.scrollHeight;
  }

  function say(text) {
    state.messages.push({ who: "ai", text: text });
    job = null;
    save();
    render();
  }
  function poll() {
    if (!job) return;
    fetch("/api/assistant/job?id=" + encodeURIComponent(job.id), { credentials: "same-origin" })
      .then(function (r) { return r.json(); })
      .then(function (j) {
        if (!job) return;
        if (j.state === "writing") {
          job.partial = j.partial || "";
          render();
          setTimeout(poll, 1000);
        } else if (j.state === "done") {
          state.messages.push({ who: "ai", text: tr("proposal"), p: { task: j.task, md: j.md, changes: j.changes, state: "pending" } });
          job = null;
          save();
          render();
        } else {
          say(j.error === "empty" ? tr("empty") : tr("error"));
        }
      })
      .catch(function () { say(tr("error")); });
  }
  function stop() {
    if (!job) return;
    fetch("/api/assistant/stop", { method: "POST", credentials: "same-origin", headers: { "Content-Type": "application/json", "X-CSRF": csrf }, body: JSON.stringify({ id: job.id }) });
    job = null;
    render();
  }
  function send(text, fixedTask) {
    var t = fixedTask || task();
    var rewrites = function (k) { return k === "edit" || k === "spelling"; };
    var earlier = state.messages.filter(function (m) { return m.who === "me"; }).map(function (m) { return m.text; });
    // On affine la proposition en attente ; sinon on part de la liste actuelle.
    var pend = lastPending();
    var base = rewrites(t) ? (pend && rewrites(pend.task) ? pend.md : current) : null;
    if (pend) pend.state = "replaced";
    state.messages.push({ who: "me", text: text });
    job = { id: "", partial: "" };
    save();
    render();
    fetch("/api/assistant", {
      method: "POST",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json", "X-CSRF": csrf },
      body: JSON.stringify({ task: t, request: text, earlier: earlier, base: base, profile: profile.value || null }),
    })
      .then(function (r) { return r.json().catch(function () { return {}; }).then(function (j) { return { ok: r.ok, j: j }; }); })
      .then(function (res) {
        if (!res.ok) { say(tr(["busy", "right", "no_model"].indexOf(res.j.error) >= 0 ? res.j.error.replace("_", "-") : "error")); return; }
        job.id = res.j.id;
        setTimeout(poll, 800);
      })
      .catch(function () { say(tr("error")); });
  }

  function show(open) {
    state.open = open;
    box.hidden = !open;
    document.body.classList.toggle("with-assistant", open);
    save();
    if (open) { render(); input.focus(); }
  }
  toggle.addEventListener("click", function () { show(box.hidden); });
  var spell = box.querySelector("[data-spelling]");
  if (spell) spell.addEventListener("click", function () { if (!job) send(tr("spelling-me"), "spelling"); });
  box.querySelector("[data-close]").addEventListener("click", function () { show(false); });
  box.querySelector("[data-clear]").addEventListener("click", function () { if (job) return; state.messages = []; save(); render(); });
  profile.value = state.profile || "";
  profile.addEventListener("change", function () { state.profile = profile.value; save(); });
  form.addEventListener("submit", function (e) {
    e.preventDefault();
    var text = input.value.trim();
    if (!text || job) return;
    input.value = "";
    send(text);
  });
  // Entrée envoie, Maj+Entrée passe à la ligne.
  input.addEventListener("keydown", function (e) {
    if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); form.requestSubmit(); }
  });
  save();
  show(!!state.open);
})();
