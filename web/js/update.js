/* FrameForge · 轻量更新提示
 * 只在右下角弹一次小浮窗，几秒后自动消失，绝不强制升级。
 * 网络失败静默跳过；只有用户点了「立即更新」才会下载并替换。
 */
(function () {
  "use strict";

  var CHECK_URL = "/api/update/check";
  var INSTALL_URL = "/api/update/install";
  var DELAY_MS = 4000;                    // 启动后延迟检测，不抢首屏
  var AUTO_HIDE_MS = 9000;                // 浮窗自动消失
  var RECHECK_MS = 6 * 60 * 60 * 1000;    // 6 小时内不重复请求
  var K_SEEN = "ff.update.seen";
  var K_LAST = "ff.update.lastcheck";

  function lsGet(k) { try { return localStorage.getItem(k); } catch (e) { return null; } }
  function lsSet(k, v) { try { localStorage.setItem(k, v); } catch (e) { /* 隐私模式忽略 */ } }

  function el(tag, cls, text) {
    var n = document.createElement(tag);
    if (cls) n.className = cls;
    if (text !== undefined && text !== null) n.textContent = text;
    return n;
  }

  function showToast(info) {
    if (document.querySelector(".ff-update-toast")) return; // 同一时刻只留一个

    var box = el("div", "ff-update-toast");
    var icon = el("div", "ut-icon", "↑");
    var body = el("div", "ut-body");
    var title = el("div", "ut-title", "发现新版本 " + info.latest);
    var desc = el("div", "ut-desc", "当前 " + (info.current || "1.0.0") + " · 不会自动升级");
    var actions = el("div", "ut-actions");
    var yes = el("button", "ut-yes", "立即更新");
    var no = el("button", "ut-no", "稍后");
    var close = el("button", "ut-close", "×");
    var msg = el("div", "ut-msg", "");
    msg.hidden = true;

    actions.appendChild(yes);
    actions.appendChild(no);
    body.appendChild(title);
    body.appendChild(desc);
    body.appendChild(actions);
    body.appendChild(msg);
    box.appendChild(icon);
    box.appendChild(body);
    box.appendChild(close);
    document.body.appendChild(box);

    var timer = null;
    function arm() {
      clearTimeout(timer);
      timer = setTimeout(hide, AUTO_HIDE_MS);
    }
    function hide() {
      clearTimeout(timer);
      box.classList.add("hide");
      setTimeout(function () { if (box.parentNode) box.parentNode.removeChild(box); }, 320);
    }
    function markSeen() { lsSet(K_SEEN, info.latest); }
    function dismiss() { markSeen(); hide(); }

    no.addEventListener("click", dismiss);
    close.addEventListener("click", dismiss);
    box.addEventListener("mouseenter", function () { clearTimeout(timer); });
    box.addEventListener("mouseleave", arm);

    yes.addEventListener("click", function () {
      markSeen(); // 不管成功失败都不再重复提示同一版本
      yes.disabled = true;
      no.disabled = true;
      msg.hidden = false;
      msg.className = "ut-msg";
      msg.textContent = "正在下载更新包…";
      arm(); // 下载中也有自动消失兜底，不挡住用户
      install(info, msg);
    });

    requestAnimationFrame(function () { box.classList.add("show"); });
    arm();
  }

  function install(info, msg) {
    var qs = new URLSearchParams();
    qs.set("url", info.url || "");
    qs.set("version", info.latest || "");
    qs.set("asset", info.asset || "");
    qs.set("size", String(info.size || 0));

    fetch(INSTALL_URL + "?" + qs.toString(), { cache: "no-store" })
      .then(function (r) { return r.json(); })
      .then(function (res) {
        msg.textContent = res.ok
          ? (res.message || "升级完成")
          : ("更新失败：" + (res.error || "请稍后重试"));
        if (!res.ok) msg.className = "ut-msg err";
      })
      .catch(function () {
        msg.className = "ut-msg err";
        msg.textContent = "更新失败：网络中断，原程序未受影响";
      });
  }

  function check() {
    var now = Date.now();
    var last = Number(lsGet(K_LAST) || 0);
    if (now - last < RECHECK_MS) return;
    lsSet(K_LAST, String(now)); // 先记时间，失败也不反复请求

    fetch(CHECK_URL, { cache: "no-store" })
      .then(function (r) { return r.json(); })
      .then(function (data) {
        if (!data || !data.ok || !data.hasUpdate || !data.latest) return;
        if (lsGet(K_SEEN) === data.latest) return;
        showToast(data);
      })
      .catch(function () { /* 断网：静默，不影响任何功能 */ });
  }

  setTimeout(check, DELAY_MS);
})();
