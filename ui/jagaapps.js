"use strict";

(() => {
  const outlet = element("jaga-outlet");
  const messages = element("jaga-messages");
  const input = element("jaga-message");
  const status = element("jaga-status");
  const history = element("jaga-history");
  const historyStatus = element("jaga-history-status");
  const conversations = new Map();
  let demo = false;
  let historyRequest = 0;

  const toolNames = {
    daily_summary: "Ringkasan hari ini",
    search_customers: "Cari pelanggan",
    create_customer: "Tambah pelanggan",
    search_orders: "Cari order",
    create_order: "Buat order",
    update_order_status: "Ubah status order",
    list_services: "Daftar layanan",
    leak_check: "Cek kebocoran",
    cash_shift_status: "Status shift kas",
    delete_order: "Usulan hapus order",
    cancel_order: "Usulan hapus order",
  };
  const statusNames = {
    needs_approval: "Menunggu persetujuan",
    pending: "Menunggu persetujuan",
    approved: "Disetujui",
    rejected: "Ditolak",
    succeeded: "Berhasil",
    completed: "Selesai",
    ok: "Berhasil",
    failed: "Gagal",
  };

  function node(tag, text) {
    const item = document.createElement(tag);
    if (text !== undefined) item.textContent = text;
    return item;
  }

  function timeLabel(value) {
    const date = new Date(value);
    return value && !Number.isNaN(date.getTime())
      ? new Intl.DateTimeFormat("id-ID", { dateStyle: "short", timeStyle: "short", timeZone: "Asia/Makassar" }).format(date) + " WITA"
      : "";
  }

  async function refreshHistory() {
    const request = ++historyRequest;
    const name = outlet.value;
    if (!name) return;
    historyStatus.textContent = "Memuat riwayat…";
    try {
      const response = await api("/api/jagaapps/history/" + encodeURIComponent(name));
      const data = await response.json();
      if (request !== historyRequest || name !== outlet.value) return;
      const entries = Array.isArray(data) ? data : data.items ?? data.entries;
      if (!Array.isArray(entries)) throw new Error("Format riwayat JagaApps belum sesuai.");
      history.replaceChildren(...entries.map((entry) => {
        const time = timeLabel(entry.created_at ?? entry.at);
        const tool = entry.tool ?? entry.action;
        const description = toolNames[tool] ?? tool ?? "Aksi agent";
        const result = statusNames[entry.status] ?? entry.status ?? "";
        return node("li", [time, description, result].filter(Boolean).join(" · "));
      }));
      historyStatus.textContent = entries.length ? "" : "Belum ada aksi agent.";
    } catch (error) {
      if (request === historyRequest) historyStatus.textContent = error.message;
    }
  }

  function resultCard(result, outletName) {
    const card = node("article");
    const { tool, data, approval } = result;
    card.append(node("h3", toolNames[tool] ?? tool), node("p", outletName));
    if (approval) {
      card.className = "jaga-approval";
      const state = node("p", "Menunggu persetujuan pemilik. Nomor permintaan " + approval.id);
      state.setAttribute("role", "status");
      const order = data.order_no ?? data.payload?.order_id;
      const reason = data.reason ?? data.payload?.reason;
      if (order) card.append(node("p", "Order " + order));
      if (typeof reason === "string" && reason) card.append(node("p", reason));
      card.append(state);
      if (approval.demo) {
        const actions = node("div");
        actions.className = "actions";
        for (const [decision, label] of [["reject", "Tolak"], ["approve", "Setujui"]]) {
          const button = node("button", label);
          button.type = "button";
          button.addEventListener("click", async () => {
            for (const control of actions.children) control.disabled = true;
            try {
              const response = await api("/api/jagaapps/demo/approvals/" + encodeURIComponent(approval.id), "POST", decision);
              const result = await response.json();
              state.textContent = statusNames[result.status] ?? "Keputusan tercatat.";
              actions.remove();
              refreshHistory();
            } catch (error) {
              state.textContent = error.message;
              for (const control of actions.children) control.disabled = false;
              refreshHistory();
            }
          });
          actions.append(button);
        }
        card.append(actions);
      } else if (approval.owner_url) {
        const link = node("a", "Buka JagaApps untuk setujui atau tolak");
        link.href = approval.owner_url;
        link.target = "_blank";
        link.rel = "noopener noreferrer";
        const refresh = node("button", "Cek status");
        refresh.type = "button";
        refresh.addEventListener("click", async () => {
          refresh.disabled = true;
          try {
            const response = await api("/api/jagaapps/approvals/" + encodeURIComponent(outletName) + "/" + encodeURIComponent(approval.id));
            const current = await response.json();
            state.textContent = (statusNames[current.status] ?? "Status: " + current.status) + ". Nomor permintaan " + approval.id;
            if (outlet.value === outletName) refreshHistory();
          } catch (error) {
            state.textContent = error.message;
          } finally {
            refresh.disabled = false;
          }
        });
        const actions = node("div");
        actions.className = "actions";
        actions.append(link, refresh);
        card.append(actions);
      }
    } else {
      const summary = data.message || data.summary;
      const orderNo = data.order?.order_no ?? data.order_no;
      const customerName = data.customer?.name ?? data.name;
      let label = statusNames[data.status] ?? "Hasil dari JagaApps diterima.";
      if (tool === "create_order" && orderNo) label = "Order " + orderNo + " dibuat.";
      if (tool === "create_customer" && customerName) label = "Pelanggan " + customerName + " ditambahkan.";
      card.append(node("p", typeof summary === "string" ? summary : label));
    }
    const details = node("details");
    details.append(node("summary", "Detail dari JagaApps"), node("pre", JSON.stringify(data, null, 2)));
    card.append(details);
    return card;
  }

  function selectOutlet() {
    const conversation = conversations.get(outlet.value);
    messages.replaceChildren(...(conversation?.cards ?? []));
    status.textContent = "";
    history.replaceChildren();
    refreshHistory();
  }

  element("jaga-refresh").addEventListener("click", refreshHistory);
  element("show-jagaapps").addEventListener("click", refreshHistory);
  outlet.addEventListener("change", selectOutlet);

  element("jaga-composer").addEventListener("submit", async (event) => {
    event.preventDefault();
    const content = input.value.trim();
    const name = outlet.value;
    const model = element("model").value.trim();
    const base_url = element("base").value.trim();
    if (!content || !name) return;
    if (!demo && (!model || !base_url)) {
      status.textContent = "Atur model yang mendukung tool di Settings untuk memakai chat JagaApps.";
      return;
    }
    if (!conversations.has(name)) conversations.set(name, { cards: [], messages: [] });
    const conversation = conversations.get(name);
    const user = { role: "user", content };
    const next = [...conversation.messages, user].slice(-12);
    function append(card) {
      conversation.cards.push(card);
      messages.append(card);
    }
    const userCard = node("article");
    userCard.append(node("strong", "Anda"), node("p", content));
    append(userCard);
    input.value = "";
    input.disabled = outlet.disabled = element("jaga-send").disabled = true;
    status.textContent = "Menghubungi JagaApps…";
    let answer = "";
    let answerCard;
    try {
      if (demo) {
        const response = await api("/api/jagaapps/demo/chat", "POST", { outlet: name, content });
        append(resultCard(await response.json(), name));
      } else {
        const response = await api("/api/jagaapps/chat", "POST", {
          outlet: name, base_url, model,
          api_key: element("key").value,
          instruction: "Anda membantu pemilik memakai JagaApps untuk outlet yang dipilih. Jawab dalam bahasa Indonesia. Gunakan tool untuk membaca data atau menjalankan tindakan yang diminta. Minta data wajib yang belum ada. Untuk penghapusan, gunakan tool hanya saat pemilik memintanya secara jelas dan order yang dimaksud sudah pasti. Pemilik meninjau permintaan di JagaApps.",
          messages: next,
        });
        await readChat(response, (text) => {
          if (!answerCard) {
            const card = node("article");
            answerCard = node("p");
            card.append(node("strong", "OpenKAIT"), answerCard);
            append(card);
          }
          answer += text;
          answerCard.textContent = answer;
        }, undefined, (result) => append(resultCard(result, name)));
      }
      if (answer.trim()) next.push({ role: "assistant", content: answer });
      conversation.messages = next;
      status.textContent = "";
    } catch (error) {
      status.textContent = error.message;
    } finally {
      input.disabled = outlet.disabled = element("jaga-send").disabled = false;
      input.focus();
      refreshHistory();
    }
  });

  jagaSettings.then((settings) => {
    if (!settings.outlets.length) return;
    demo = settings.demo;
    element("show-jagaapps").hidden = false;
    outlet.replaceChildren(...settings.outlets.map((name) => node("option", name)));
    element("jaga-mode").textContent = demo
      ? "Data contoh. Coba: ringkasan hari ini, cari pelanggan Budi, buat order, atau hapus order."
      : "Model di Settings menerima hasil tool untuk menjawab pertanyaan.";
    if (demo) refreshHistory();
  });
})();
