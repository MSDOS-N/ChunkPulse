(() => {
  const state = {
    session: sessionStorage.getItem("cp_session") || "",
    overview: null,
    activeDim: "minecraft:overworld",
    selected: null, // { dim, cx, cz }
    hover: null,
    camX: 0,
    camZ: 0,
    cellPx: 28,
    ws: null,
    dragging: false,
    dragMoved: false,
    lastMouseX: 0,
    lastMouseY: 0,
  };

  const els = {
    tps: document.getElementById("kpi-tps"),
    mspt: document.getElementById("kpi-mspt"),
    active: document.getElementById("kpi-active"),
    warn: document.getElementById("kpi-warn"),
    quar: document.getElementById("kpi-quar"),
    drops: document.getElementById("kpi-drops"),
    dimSelect: document.getElementById("dim-select"),
    connBadge: document.getElementById("conn-badge"),
    filter: document.getElementById("chunk-filter"),
    chunkList: document.getElementById("chunk-list"),
    auditList: document.getElementById("audit-list"),
    canvas: document.getElementById("chunk-map"),
    hoverCoords: document.getElementById("hover-coords"),
    inspCoords: document.getElementById("insp-coords"),
    inspEmpty: document.getElementById("inspector-empty"),
    inspBody: document.getElementById("inspector-body"),
    inspBanner: document.getElementById("insp-status-banner"),
    inspStatus: document.getElementById("insp-status-label"),
    inspReason: document.getElementById("insp-reason"),
    mEma: document.getElementById("m-ema"),
    m20: document.getElementById("m-20t"),
    m100: document.getElementById("m-100t"),
    m1200: document.getElementById("m-1200t"),
    bBe: document.getElementById("b-be"),
    bEnt: document.getElementById("b-ent"),
    bRs: document.getElementById("b-rs"),
    bRf: document.getElementById("b-rf"),
    sparkline: document.getElementById("sparkline"),
    snapshotList: document.getElementById("snapshot-list"),
    authModal: document.getElementById("auth-modal"),
    authForm: document.getElementById("auth-form"),
    tokenInput: document.getElementById("token-input"),
    authErr: document.getElementById("auth-err"),
    regenModal: document.getElementById("regen-modal"),
    regenTarget: document.getElementById("regen-target-label"),
    regenExpected: document.getElementById("regen-confirm-expected"),
    regenInput: document.getElementById("regen-confirm-input"),
    toast: document.getElementById("toast"),
  };

  function showToast(msg) {
    els.toast.textContent = msg;
    els.toast.classList.remove("hidden");
    clearTimeout(showToast._t);
    showToast._t = setTimeout(() => els.toast.classList.add("hidden"), 4000);
  }

  function authHeaders() {
    const h = { "Content-Type": "application/json" };
    if (state.session) h["Authorization"] = `Bearer ${state.session}`;
    return h;
  }

  async function exchangeToken(token) {
    const res = await fetch("/api/auth/exchange", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ token }),
    });
    if (!res.ok) {
      throw new Error("Invalid or expired token");
    }
    const data = await res.json();
    state.session = data.session;
    sessionStorage.setItem("cp_session", data.session);
    els.authModal.classList.add("hidden");
    els.authErr.textContent = "";
    connectWs();
  }

  async function initAuth() {
    const url = new URL(window.location.href);
    const urlToken = url.searchParams.get("token");
    if (urlToken) {
      url.searchParams.delete("token");
      window.history.replaceState({}, "", url.pathname + url.search);
      try {
        await exchangeToken(urlToken);
        return;
      } catch (e) {
        els.authErr.textContent = e.message;
      }
    }

    const me = await fetch("/api/auth/me", { headers: authHeaders() });
    if (me.ok) {
      els.authModal.classList.add("hidden");
      connectWs();
    } else {
      els.authModal.classList.remove("hidden");
    }
  }

  function connectWs() {
    if (state.ws) {
      state.ws.close();
      state.ws = null;
    }
    const proto = location.protocol === "https:" ? "wss:" : "ws:";
    const qs = state.session ? `?session=${encodeURIComponent(state.session)}` : "";
    const ws = new WebSocket(`${proto}//${location.host}/ws${qs}`);
    state.ws = ws;

    ws.onopen = () => {
      els.connBadge.textContent = "WS Live";
      els.connBadge.className = "conn live";
    };
    ws.onclose = () => {
      els.connBadge.textContent = "Disconnected";
      els.connBadge.className = "conn offline";
      setTimeout(() => {
        if (!state.ws || state.ws.readyState === WebSocket.CLOSED) connectWs();
      }, 2000);
    };
    ws.onmessage = (ev) => {
      try {
        state.overview = JSON.parse(ev.data);
        renderOverview();
      } catch (_) {}
    };
  }

  function renderOverview() {
    const ov = state.overview;
    if (!ov) return;

    els.tps.textContent = ov.tps.toFixed(2);
    els.mspt.textContent = `${ov.mspt.toFixed(2)} ms`;
    els.active.textContent = String(ov.active_chunks.length);
    els.warn.textContent = String(ov.warning_count);
    els.quar.textContent = String(ov.quarantined_count);
    els.drops.textContent = String(ov.ring_dropped_samples);

    // Sync dimensions dropdown
    const existing = Array.from(els.dimSelect.options).map((o) => o.value);
    if (JSON.stringify(existing) !== JSON.stringify(ov.dimensions)) {
      els.dimSelect.innerHTML = "";
      for (const dim of ov.dimensions) {
        const opt = document.createElement("option");
        opt.value = dim;
        opt.textContent = dim;
        els.dimSelect.appendChild(opt);
      }
      if (ov.dimensions.includes(state.activeDim)) {
        els.dimSelect.value = state.activeDim;
      } else if (ov.dimensions.length > 0) {
        state.activeDim = ov.dimensions[0];
        els.dimSelect.value = state.activeDim;
      }
    }

    renderChunkList();
    renderAuditList();
    renderInspectorFromOverview();
    drawMap();
  }

  function renderChunkList() {
    const ov = state.overview;
    if (!ov) return;
    const q = els.filter.value.trim().toLowerCase();
    const list = ov.active_chunks.filter((c) => {
      if (c.dim !== state.activeDim) return false;
      if (!q) return true;
      return (
        `${c.cx},${c.cz}`.includes(q) ||
        (c.reason && c.reason.toLowerCase().includes(q)) ||
        c.status.includes(q)
      );
    });

    els.chunkList.innerHTML = "";
    for (const c of list.slice(0, 80)) {
      const div = document.createElement("div");
      const isSel =
        state.selected &&
        state.selected.dim === c.dim &&
        state.selected.cx === c.cx &&
        state.selected.cz === c.cz;
      div.className = `chunk-item ${c.status}${isSel ? " selected" : ""}`;
      div.innerHTML = `
        <div class="row1">
          <span class="mono">(${c.cx}, ${c.cz})</span>
          <span class="mono">${c.ema_ms.toFixed(2)} ms/t</span>
        </div>
        <div class="row2">${c.reason || `BE:${c.be_ticks_per_tick} E:${c.entity_ticks_per_tick} RS:${c.redstone_updates_per_tick}`}</div>
      `;
      div.onclick = () => selectChunk(c.dim, c.cx, c.cz, true);
      els.chunkList.appendChild(div);
    }
  }

  function renderAuditList() {
    const ov = state.overview;
    if (!ov) return;
    els.auditList.innerHTML = "";
    for (const ev of (ov.recent_events || []).slice(0, 30)) {
      const div = document.createElement("div");
      div.className = `audit-item ${ev.level}`;
      const ts = new Date(ev.timestamp_unix * 1000).toLocaleTimeString();
      div.textContent = `[${ts}] ${ev.message}`;
      els.auditList.appendChild(div);
    }
  }

  async function selectChunk(dim, cx, cz, panTo) {
    state.selected = { dim, cx, cz };
    if (panTo) {
      state.camX = cx + 0.5;
      state.camZ = cz + 0.5;
    }
    renderChunkList();
    renderInspectorFromOverview();
    drawMap();
    await fetchChunkDetail();
  }

  function renderInspectorFromOverview() {
    const sel = state.selected;
    if (!sel || !state.overview) {
      els.inspEmpty.classList.remove("hidden");
      els.inspBody.classList.add("hidden");
      return;
    }
    els.inspEmpty.classList.add("hidden");
    els.inspBody.classList.remove("hidden");
    els.inspCoords.textContent = `${sel.dim} (${sel.cx}, ${sel.cz}) [${sel.cx * 16}..${sel.cx * 16 + 15}, ${sel.cz * 16}..${sel.cz * 16 + 15}]`;

    const c = state.overview.active_chunks.find(
      (x) => x.dim === sel.dim && x.cx === sel.cx && x.cz === sel.cz
    );
    if (!c) {
      els.inspBanner.className = "status-banner";
      els.inspStatus.textContent = "IDLE / NO TELEMETRY";
      els.inspReason.textContent = "Chunk currently has zero tracked tick load.";
      els.mEma.textContent = "0.00 ms/t";
      els.m20.textContent = "0.00 ms/t";
      els.m100.textContent = "0.00 ms/t";
      els.m1200.textContent = "0.00 ms/t";
      els.bBe.textContent = "0.00 ms (0/t)";
      els.bEnt.textContent = "0.00 ms (0/t)";
      els.bRs.textContent = "0.00 ms (0 upd/t)";
      els.bRf.textContent = "0.00 ms";
      drawSparkline([]);
      return;
    }

    els.inspBanner.className = `status-banner ${c.status}`;
    els.inspStatus.textContent = c.status.toUpperCase();
    els.inspReason.textContent = c.reason || "Operating within normal thresholds";
    els.mEma.textContent = `${c.ema_ms.toFixed(2)} ms/t`;
    els.m20.textContent = `${c.win_20t_ms.toFixed(2)} ms/t`;
    els.m100.textContent = `${c.win_100t_ms.toFixed(2)} ms/t`;
    els.m1200.textContent = `${c.win_1200t_ms.toFixed(2)} ms/t`;
    els.bBe.textContent = `${c.be_ms.toFixed(2)} ms (${c.be_ticks_per_tick}/t)`;
    els.bEnt.textContent = `${c.entity_ms.toFixed(2)} ms (${c.entity_ticks_per_tick}/t)`;
    els.bRs.textContent = `${c.redstone_ms.toFixed(2)} ms (${c.redstone_updates_per_tick} upd/t)`;
    els.bRf.textContent = `${c.random_fluid_ms.toFixed(2)} ms`;
    drawSparkline(c.sparkline_ms || []);
  }

  function drawSparkline(values) {
    const canvas = els.sparkline;
    const ctx = canvas.getContext("2d");
    const w = canvas.width;
    const h = canvas.height;
    ctx.clearRect(0, 0, w, h);
    if (!values.length) return;
    const maxV = Math.max(1.0, ...values);
    ctx.strokeStyle = "#38bdf8";
    ctx.lineWidth = 2;
    ctx.beginPath();
    values.forEach((v, i) => {
      const x = (i / Math.max(1, values.length - 1)) * (w - 8) + 4;
      const y = h - 6 - (v / maxV) * (h - 12);
      if (i === 0) ctx.moveTo(x, y);
      else ctx.lineTo(x, y);
    });
    ctx.stroke();
  }

  async function fetchChunkDetail() {
    const sel = state.selected;
    if (!sel) return;
    const res = await fetch(
      `/api/chunk?dim=${encodeURIComponent(sel.dim)}&cx=${sel.cx}&cz=${sel.cz}`,
      { headers: authHeaders() }
    );
    if (!res.ok) return;
    const data = await res.json();
    els.snapshotList.innerHTML = "";
    if (!data.snapshots || data.snapshots.length === 0) {
      els.snapshotList.innerHTML = `<div class="muted" style="font-size:12px;">No Undo snapshots saved for this chunk yet.</div>`;
      return;
    }
    for (const s of data.snapshots) {
      const row = document.createElement("div");
      row.className = "snap-row";
      const when = new Date(s.created_at_unix * 1000).toLocaleString();
      const kb = (s.compressed_bytes / 1024).toFixed(1);
      row.innerHTML = `
        <div class="snap-meta">
          <strong class="mono">${s.id}</strong>
          <span>${when} · ${kb} KiB · by ${s.created_by}</span>
        </div>
        <button type="button" class="btn primary">Undo</button>
      `;
      row.querySelector("button").onclick = () => runAction("/api/chunk/undo", { snapshot_id: s.id });
      els.snapshotList.appendChild(row);
    }
  }

  async function runAction(url, extra = {}) {
    const sel = state.selected;
    if (!sel) return;
    const res = await fetch(url, {
      method: "POST",
      headers: authHeaders(),
      body: JSON.stringify({ dim: sel.dim, cx: sel.cx, cz: sel.cz, ...extra }),
    });
    const data = await res.json().catch(() => ({ ok: false, message: "Request failed" }));
    showToast(data.message || (data.ok ? "Done" : "Failed"));
    await fetchChunkDetail();
  }

  function drawMap() {
    const canvas = els.canvas;
    const dpr = window.devicePixelRatio || 1;
    const rect = canvas.getBoundingClientRect();
    if (canvas.width !== Math.floor(rect.width * dpr) || canvas.height !== Math.floor(rect.height * dpr)) {
      canvas.width = Math.floor(rect.width * dpr);
      canvas.height = Math.floor(rect.height * dpr);
    }
    const ctx = canvas.getContext("2d");
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    const w = rect.width;
    const h = rect.height;
    ctx.clearRect(0, 0, w, h);

    const cell = state.cellPx;
    const halfW = w / 2;
    const halfH = h / 2;
    const toScreenX = (cx) => halfW + (cx - state.camX) * cell;
    const toScreenY = (cz) => halfH + (cz - state.camZ) * cell;

    // Grid
    const minCx = Math.floor(state.camX - halfW / cell) - 1;
    const maxCx = Math.ceil(state.camX + halfW / cell) + 1;
    const minCz = Math.floor(state.camZ - halfH / cell) - 1;
    const maxCz = Math.ceil(state.camZ + halfH / cell) + 1;

    ctx.strokeStyle = "rgba(255,255,255,0.05)";
    ctx.lineWidth = 1;
    ctx.beginPath();
    for (let cx = minCx; cx <= maxCx; cx++) {
      const x = toScreenX(cx);
      ctx.moveTo(x, 0);
      ctx.lineTo(x, h);
    }
    for (let cz = minCz; cz <= maxCz; cz++) {
      const y = toScreenY(cz);
      ctx.moveTo(0, y);
      ctx.lineTo(w, y);
    }
    ctx.stroke();

    // Origin axes
    ctx.strokeStyle = "rgba(56, 189, 248, 0.25)";
    ctx.beginPath();
    ctx.moveTo(toScreenX(0), 0);
    ctx.lineTo(toScreenX(0), h);
    ctx.moveTo(0, toScreenY(0));
    ctx.lineTo(w, toScreenY(0));
    ctx.stroke();

    const ov = state.overview;
    if (ov) {
      for (const c of ov.active_chunks) {
        if (c.dim !== state.activeDim) continue;
        if (c.cx < minCx || c.cx > maxCx || c.cz < minCz || c.cz > maxCz) continue;
        const x = toScreenX(c.cx);
        const y = toScreenY(c.cz);
        const alpha = Math.min(0.85, 0.28 + c.ema_ms / 16.0);
        if (c.status === "quarantined") {
          ctx.fillStyle = `rgba(239, 68, 68, 0.72)`;
        } else if (c.status === "warning") {
          ctx.fillStyle = `rgba(245, 158, 11, ${alpha})`;
        } else {
          ctx.fillStyle = `rgba(34, 197, 94, ${Math.min(0.55, 0.16 + c.ema_ms / 10.0)})`;
        }
        ctx.fillRect(x + 1, y + 1, cell - 2, cell - 2);
        if (c.status === "quarantined") {
          ctx.strokeStyle = "#fca5a5";
          ctx.lineWidth = 1.5;
          ctx.strokeRect(x + 1.5, y + 1.5, cell - 3, cell - 3);
        }
      }

      // Players
      for (const p of ov.players) {
        if (p.dim !== state.activeDim) continue;
        const px = toScreenX(p.x / 16.0);
        const py = toScreenY(p.z / 16.0);
        ctx.fillStyle = "#38bdf8";
        ctx.beginPath();
        ctx.arc(px, py, 5, 0, Math.PI * 2);
        ctx.fill();
        ctx.strokeStyle = "#0b0f17";
        ctx.lineWidth = 1.5;
        ctx.stroke();
        ctx.fillStyle = "#e6edf7";
        ctx.font = "11px Inter, sans-serif";
        ctx.fillText(p.name, px + 8, py + 4);
      }
    }

    if (state.selected && state.selected.dim === state.activeDim) {
      const sx = toScreenX(state.selected.cx);
      const sy = toScreenY(state.selected.cz);
      ctx.strokeStyle = "#38bdf8";
      ctx.lineWidth = 2.5;
      ctx.strokeRect(sx + 1, sy + 1, cell - 2, cell - 2);
    }

    if (state.hover) {
      const hx = toScreenX(state.hover.cx);
      const hy = toScreenY(state.hover.cz);
      ctx.strokeStyle = "rgba(255,255,255,0.45)";
      ctx.lineWidth = 1;
      ctx.strokeRect(hx + 0.5, hy + 0.5, cell - 1, cell - 1);
    }
  }

  function screenToChunk(clientX, clientY) {
    const rect = els.canvas.getBoundingClientRect();
    const x = clientX - rect.left;
    const y = clientY - rect.top;
    const cx = Math.floor((x - rect.width / 2) / state.cellPx + state.camX);
    const cz = Math.floor((y - rect.height / 2) / state.cellPx + state.camZ);
    return { cx, cz };
  }

  els.canvas.addEventListener("mousedown", (e) => {
    state.dragging = true;
    state.dragMoved = false;
    state.lastMouseX = e.clientX;
    state.lastMouseY = e.clientY;
  });
  window.addEventListener("mouseup", () => { state.dragging = false; });
  window.addEventListener("mousemove", (e) => {
    if (state.dragging) {
      const dx = e.clientX - state.lastMouseX;
      const dy = e.clientY - state.lastMouseY;
      if (Math.abs(dx) > 2 || Math.abs(dy) > 2) state.dragMoved = true;
      state.lastMouseX = e.clientX;
      state.lastMouseY = e.clientY;
      state.camX -= dx / state.cellPx;
      state.camZ -= dy / state.cellPx;
      drawMap();
    } else if (e.target === els.canvas) {
      const pos = screenToChunk(e.clientX, e.clientY);
      state.hover = pos;
      els.hoverCoords.textContent = `Chunk: (${pos.cx}, ${pos.cz}) · Block: (${pos.cx * 16}, ${pos.cz * 16})`;
      drawMap();
    }
  });
  els.canvas.addEventListener("click", (e) => {
    if (state.dragMoved) return;
    const pos = screenToChunk(e.clientX, e.clientY);
    selectChunk(state.activeDim, pos.cx, pos.cz, false);
  });
  els.canvas.addEventListener("wheel", (e) => {
    e.preventDefault();
    const factor = e.deltaY < 0 ? 1.15 : 0.87;
    state.cellPx = Math.max(8, Math.min(80, state.cellPx * factor));
    drawMap();
  }, { passive: false });

  els.dimSelect.onchange = () => {
    state.activeDim = els.dimSelect.value;
    renderChunkList();
    drawMap();
  };
  els.filter.oninput = renderChunkList;

  document.getElementById("btn-center-origin").onclick = () => {
    state.camX = 0; state.camZ = 0; drawMap();
  };
  document.getElementById("btn-center-player").onclick = () => {
    const p = state.overview?.players?.find((x) => x.dim === state.activeDim);
    if (p) { state.camX = p.x / 16.0; state.camZ = p.z / 16.0; drawMap(); }
  };
  document.getElementById("btn-zoom-in").onclick = () => {
    state.cellPx = Math.min(80, state.cellPx * 1.25); drawMap();
  };
  document.getElementById("btn-zoom-out").onclick = () => {
    state.cellPx = Math.max(8, state.cellPx * 0.8); drawMap();
  };

  document.getElementById("act-quarantine").onclick = () =>
    runAction("/api/chunk/quarantine", { reason: "Manual quarantine from Web UI" });
  document.getElementById("act-unfreeze").onclick = () =>
    runAction("/api/chunk/unfreeze");
  document.getElementById("act-purge").onclick = () =>
    runAction("/api/chunk/purge");
  document.getElementById("act-refresh-detail").onclick = fetchChunkDetail;

  document.getElementById("act-regen").onclick = () => {
    if (!state.selected) return;
    const label = `${state.selected.cx},${state.selected.cz}`;
    els.regenTarget.textContent = `${state.selected.dim} (${label})`;
    els.regenExpected.textContent = label;
    els.regenInput.value = "";
    els.regenModal.classList.remove("hidden");
  };
  document.getElementById("regen-cancel").onclick = () => els.regenModal.classList.add("hidden");
  document.getElementById("regen-submit").onclick = async () => {
    if (!state.selected) return;
    const expected = `${state.selected.cx},${state.selected.cz}`;
    if (els.regenInput.value.trim() !== expected) {
      showToast(`Please type ${expected} exactly`);
      return;
    }
    els.regenModal.classList.add("hidden");
    await runAction("/api/chunk/regenerate", { confirm: expected });
  };

  els.authForm.onsubmit = async (e) => {
    e.preventDefault();
    try {
      await exchangeToken(els.tokenInput.value.trim());
    } catch (err) {
      els.authErr.textContent = err.message;
    }
  };

  window.addEventListener("resize", drawMap);
  initAuth();
})();
