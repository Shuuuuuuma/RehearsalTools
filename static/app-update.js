/* アプリ本体（exe）の最新リリース確認・通知バッジ・更新モーダル */
(function () {
  let updateInfo = null;

  function escHtml(s) {
    return String(s ?? "")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");
  }

  function ensureModal() {
    let modal = document.getElementById("appUpdateModal");
    if (modal) return modal;
    modal = document.createElement("div");
    modal.id = "appUpdateModal";
    modal.className = "fixed inset-0 bg-black/60 hidden items-center justify-center p-4 z-50";
    modal.innerHTML = `
      <div class="bg-white rounded-2xl max-w-md w-full p-4 space-y-3 shadow-xl text-xs text-slate-800">
        <div class="flex items-center justify-between border-b border-slate-200 pb-2">
          <h3 class="text-sm font-bold text-slate-900">⬆ 新しいバージョンが公開されています</h3>
          <button type="button" id="appUpdateCloseX" class="text-slate-400 hover:text-slate-700 text-lg leading-none">✕</button>
        </div>
        <div id="appUpdateMeta" class="flex items-center gap-2 bg-amber-50 border border-amber-200 rounded-lg px-3 py-2 font-semibold"></div>
        <div id="appUpdateNotesWrap" class="hidden space-y-1">
          <div class="text-[11px] font-semibold text-slate-500">リリースノート</div>
          <pre id="appUpdateNotes" class="whitespace-pre-wrap font-sans text-[11px] bg-slate-50 border border-slate-200 rounded-lg p-2.5 max-h-48 overflow-y-auto text-slate-700"></pre>
        </div>
        <div id="appUpdateStatus" class="hidden text-[11px] rounded-lg px-2.5 py-1.5"></div>
        <div class="flex flex-wrap justify-end gap-2 pt-2 border-t border-slate-200">
          <button type="button" id="appUpdateCloseBtn" class="border border-slate-300 bg-white hover:bg-slate-50 text-slate-700 px-3 py-1.5 rounded-lg">あとで</button>
          <button type="button" id="appUpdateOpenBtn" class="border border-sky-300 bg-sky-50 hover:bg-sky-100 text-sky-800 font-bold px-3 py-1.5 rounded-lg">🌐 リリースページを開く</button>
          <button type="button" id="appUpdateSelfBtn" class="hidden bg-pink-600 hover:bg-pink-700 text-white font-bold px-3.5 py-1.5 rounded-lg">⬇ 自動更新して再起動</button>
        </div>
      </div>
    `;
    document.body.appendChild(modal);

    const close = () => {
      modal.classList.add("hidden");
      modal.classList.remove("flex");
    };
    modal.addEventListener("click", (e) => {
      if (e.target === modal) close();
    });
    document.getElementById("appUpdateCloseX").addEventListener("click", close);
    document.getElementById("appUpdateCloseBtn").addEventListener("click", close);
    document.addEventListener("keydown", (e) => {
      if (e.key === "Escape" && !modal.classList.contains("hidden")) close();
    });
    document.getElementById("appUpdateOpenBtn").addEventListener("click", async () => {
      if (!updateInfo?.release_url) return;
      try {
        await fetch("/api/open_url", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ url: updateInfo.release_url }),
        });
      } catch {}
    });
    document.getElementById("appUpdateSelfBtn").addEventListener("click", async () => {
      if (!updateInfo?.download_url) return;
      const btn = document.getElementById("appUpdateSelfBtn");
      const st = document.getElementById("appUpdateStatus");
      btn.disabled = true;
      btn.textContent = "ダウンロード中...";
      st.className = "text-[11px] rounded-lg px-2.5 py-1.5 bg-sky-50 border border-sky-200 text-sky-800";
      st.textContent = "最新の exe をダウンロードしています．完了後に自動で再起動します...";
      try {
        const res = await fetch("/api/app/self_update", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ download_url: updateInfo.download_url }),
        });
        const data = await res.json();
        if (!res.ok) throw new Error(data.detail || "更新に失敗しました");
        st.className = "text-[11px] rounded-lg px-2.5 py-1.5 bg-emerald-50 border border-emerald-200 text-emerald-800 font-bold";
        st.textContent = "ダウンロード完了！まもなく再起動して最新版に切り替わります．";
      } catch (e) {
        st.className = "text-[11px] rounded-lg px-2.5 py-1.5 bg-rose-50 border border-rose-200 text-rose-700";
        st.textContent = `自動更新できませんでした：${e.message}`;
        btn.disabled = false;
        btn.textContent = "⬇ 自動更新して再起動";
      }
    });
    return modal;
  }

  function openUpdateModal() {
    if (!updateInfo) return;
    const modal = ensureModal();
    document.getElementById("appUpdateMeta").innerHTML =
      `<span class="text-slate-600">現在：v${escHtml(updateInfo.current)}</span>` +
      `<span class="text-amber-600">→</span>` +
      `<span class="text-pink-700 font-bold">最新：${escHtml(updateInfo.latest)}</span>`;
    const notesWrap = document.getElementById("appUpdateNotesWrap");
    const notesEl = document.getElementById("appUpdateNotes");
    if (updateInfo.notes && updateInfo.notes.trim()) {
      notesEl.textContent = updateInfo.notes.trim();
      notesWrap.classList.remove("hidden");
    } else {
      notesWrap.classList.add("hidden");
    }
    const selfBtn = document.getElementById("appUpdateSelfBtn");
    if (updateInfo.can_self_update && updateInfo.download_url) {
      selfBtn.classList.remove("hidden");
    } else {
      selfBtn.classList.add("hidden");
    }
    const st = document.getElementById("appUpdateStatus");
    st.className = "hidden text-[11px] rounded-lg px-2.5 py-1.5";
    st.textContent = "";
    modal.classList.remove("hidden");
    modal.classList.add("flex");
  }

  async function checkAppUpdate() {
    const badge = document.getElementById("appUpdateBadge");
    if (!badge) return;
    try {
      const res = await fetch("/api/app/update_check");
      if (!res.ok) return;
      const data = await res.json();
      if (!data?.has_update) return;
      updateInfo = data;
      badge.textContent = `⬆ 新版 ${data.latest}`;
      badge.title = `新しい exe（${data.latest}）が公開されています．クリックして更新できます．`;
      badge.classList.remove("hidden");
      badge.addEventListener("click", openUpdateModal);
    } catch {
      // オフライン時は静かに無視
    }
  }

  window.addEventListener("DOMContentLoaded", () => {
    setTimeout(checkAppUpdate, 1200);
  });
})();
