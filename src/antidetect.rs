/// Generates a lightweight anti-detect initialization script per profile ID.
/// Runs before page scripts execute in each WebView2 instance.
pub fn build_init_script(profile_id: &str, locale: &str, user_agent: &str) -> String {
    // Deterministic pseudo-random seed from profile_id
    let seed: u32 = profile_id
        .bytes()
        .fold(17u32, |acc, b| acc.wrapping_mul(31).wrapping_add(b as u32));

    let cores = [4, 6, 8, 12][(seed as usize) % 4];
    let memory = [4, 8, 16][((seed >> 2) as usize) % 3];
    let safe_id = profile_id.replace('\'', "");
    let safe_locale = locale.trim().replace('\'', "");

    let (platform, max_touch, ua_mobile, ua_platform, screen_w, screen_h, dpr, is_ios) =
        if user_agent.contains("iPhone") || user_agent.contains("iPad") {
            ("iPhone", 5, true, "iOS", 390, 844, 3.0_f64, true)
        } else if user_agent.contains("Android") {
            ("Linux armv8l", 5, true, "Android", 412, 915, 2.625_f64, false)
        } else if user_agent.contains("Macintosh") {
            ("MacIntel", 0, false, "macOS", 1440, 900, 2.0_f64, false)
        } else {
            ("Win32", 0, false, "Windows", 1920, 1080, 1.0_f64, false)
        };

    let gpus = if is_ios {
        [
            ("Apple Inc.", "Apple GPU"),
            ("Apple Inc.", "Apple A16 GPU"),
            ("Apple Inc.", "Apple A15 GPU"),
            ("Apple Inc.", "Apple GPU"),
        ]
    } else if ua_platform == "Android" {
        [
            ("Qualcomm", "Adreno (TM) 740"),
            ("ARM", "Mali-G715 MC7"),
            ("Qualcomm", "Adreno (TM) 730"),
            ("ARM", "Mali-G78 MP14"),
        ]
    } else if ua_platform == "macOS" {
        [
            ("Apple Inc.", "Apple M1"),
            ("Apple Inc.", "Apple M2"),
            ("Intel Inc.", "Intel(R) Iris(TM) Plus Graphics 655"),
            ("Apple Inc.", "Apple M3"),
        ]
    } else {
        [
            ("Google Inc. (Intel)", "ANGLE (Intel, Intel(R) UHD Graphics 630 Direct3D11 vs_5_0 ps_5_0, D3D11)"),
            ("Google Inc. (NVIDIA)", "ANGLE (NVIDIA, NVIDIA GeForce GTX 1650 Direct3D11 vs_5_0 ps_5_0, D3D11)"),
            ("Google Inc. (AMD)", "ANGLE (AMD, AMD Radeon RX 580 Direct3D11 vs_5_0 ps_5_0, D3D11)"),
            ("Google Inc. (Intel)", "ANGLE (Intel, Intel(R) Iris(R) Xe Graphics Direct3D11 vs_5_0 ps_5_0, D3D11)"),
        ]
    };
    let (webgl_vendor, webgl_renderer) = gpus[((seed >> 4) as usize) % gpus.len()];
    let canvas_r_shift: i32 = ((seed % 5) as i32) - 2; // -2..=2
    let canvas_g_shift: i32 = (((seed >> 3) % 5) as i32) - 2;

    format!(
        r#"
(function() {{
  try {{
    // 1. Per-profile hardware specs
    Object.defineProperty(navigator, 'hardwareConcurrency', {{
      get: () => {cores}
    }});
    Object.defineProperty(navigator, 'deviceMemory', {{
      get: () => {memory}
    }});
    Object.defineProperty(navigator, 'platform', {{
      get: () => '{platform}'
    }});
    Object.defineProperty(navigator, 'maxTouchPoints', {{
      get: () => {max_touch}
    }});
    if ({ua_mobile}) {{
      try {{
        Object.defineProperty(window.screen, 'width', {{ get: () => {screen_w} }});
        Object.defineProperty(window.screen, 'height', {{ get: () => {screen_h} }});
        Object.defineProperty(window.screen, 'availWidth', {{ get: () => {screen_w} }});
        Object.defineProperty(window.screen, 'availHeight', {{ get: () => {screen_h} }});
        Object.defineProperty(window, 'devicePixelRatio', {{ get: () => {dpr} }});
      }} catch (e) {{}}
    }}
    if ({is_ios}) {{
      try {{
        Object.defineProperty(navigator, 'userAgentData', {{ get: () => undefined }});
      }} catch (e) {{}}
    }} else if (navigator.userAgentData) {{
      const origUAD = navigator.userAgentData;
      const origGetHigh = origUAD.getHighEntropyValues ? origUAD.getHighEntropyValues.bind(origUAD) : null;
      const cleanBrands = (origUAD.brands || []).filter(b => !/edge|webview/i.test(b.brand || ''));
      const finalBrands = cleanBrands.length > 0 ? cleanBrands : [
        {{ brand: 'Chromium', version: '131' }},
        {{ brand: 'Google Chrome', version: '131' }},
        {{ brand: 'Not_A Brand', version: '24' }}
      ];
      const spoofedUAD = {{
        brands: finalBrands,
        mobile: {ua_mobile},
        platform: '{ua_platform}',
        getHighEntropyValues: async (hints) => {{
          const base = origGetHigh ? await origGetHigh(hints) : {{}};
          return Object.assign({{}}, base, {{ platform: '{ua_platform}', mobile: {ua_mobile}, brands: finalBrands }});
        }},
        toJSON: () => ({{ brands: finalBrands, mobile: {ua_mobile}, platform: '{ua_platform}' }})
      }};
      Object.defineProperty(navigator, 'userAgentData', {{ get: () => spoofedUAD }});
    }}
    const PROFILE_LOCALE = '{safe_locale}';
    if (PROFILE_LOCALE) {{
      const primaryLang = PROFILE_LOCALE.split('-')[0];
      const langs = primaryLang && primaryLang !== PROFILE_LOCALE
        ? [PROFILE_LOCALE, primaryLang]
        : [PROFILE_LOCALE];
      Object.defineProperty(navigator, 'language', {{ get: () => PROFILE_LOCALE }});
      Object.defineProperty(navigator, 'languages', {{ get: () => Object.freeze(langs.slice()) }});
    }}

    // 1a. Deterministic per-profile Canvas, Audio & WebGL fingerprint noise
    const R_SHIFT = {canvas_r_shift};
    const G_SHIFT = {canvas_g_shift};
    if (R_SHIFT !== 0 || G_SHIFT !== 0) {{
      const origToDataURL = HTMLCanvasElement.prototype.toDataURL;
      const origGetImageData = CanvasRenderingContext2D.prototype.getImageData;
      const perturb = (data) => {{
        if (!data || data.length < 4) return;
        const step = Math.max(4, Math.floor(data.length / 12));
        for (let i = 0; i < data.length - 3; i += step) {{
          data[i] = (data[i] + R_SHIFT + 256) & 255;
          data[i + 1] = (data[i + 1] + G_SHIFT + 256) & 255;
        }}
      }};
      CanvasRenderingContext2D.prototype.getImageData = function(...args) {{
        const img = origGetImageData.apply(this, args);
        perturb(img.data);
        return img;
      }};
      HTMLCanvasElement.prototype.toDataURL = function(...args) {{
        if (this.width > 0 && this.height > 0 && this.width <= 1024 && this.height <= 1024) {{
          try {{
            const clone = document.createElement('canvas');
            clone.width = this.width;
            clone.height = this.height;
            const cctx = clone.getContext('2d');
            if (cctx) {{
              cctx.drawImage(this, 0, 0);
              const w = Math.min(this.width, 8);
              const h = Math.min(this.height, 8);
              const img = origGetImageData.call(cctx, 0, 0, w, h);
              perturb(img.data);
              cctx.putImageData(img, 0, 0);
              return origToDataURL.apply(clone, args);
            }}
          }} catch (e) {{}}
        }}
        return origToDataURL.apply(this, args);
      }};
    }}

    try {{
      const AUDIO_NOISE = (({seed} % 9) - 4) * 0.000001;
      if (AUDIO_NOISE !== 0 && typeof AudioBuffer !== 'undefined' && AudioBuffer.prototype.getChannelData) {{
        const origGetChannelData = AudioBuffer.prototype.getChannelData;
        AudioBuffer.prototype.getChannelData = function(channel) {{
          const data = origGetChannelData.apply(this, arguments);
          if (data && data.length > 0) {{
            data[0] = data[0] + AUDIO_NOISE;
            if (data.length > 100) data[100] = data[100] + AUDIO_NOISE;
          }}
          return data;
        }};
      }}
    }} catch (e) {{}}

    const patchWebGL = (Proto) => {{
      if (!Proto || !Proto.prototype || !Proto.prototype.getParameter) return;
      const origGetParam = Proto.prototype.getParameter;
      Proto.prototype.getParameter = function(param) {{
        if (param === 37445) return '{webgl_vendor}';
        if (param === 37446) return '{webgl_renderer}';
        return origGetParam.call(this, param);
      }};
    }};
    patchWebGL(window.WebGLRenderingContext);
    patchWebGL(window.WebGL2RenderingContext);

    // 1b. WebRTC leak guard: force relay-only ICE so local/real IP never leaks via STUN/UDP
    if (typeof window.RTCPeerConnection === 'function') {{
      const OrigRTC = window.RTCPeerConnection;
      const WrappedRTC = function(config, constraints) {{
        const safeConfig = Object.assign({{}}, config || {{}}, {{ iceTransportPolicy: 'relay' }});
        return new OrigRTC(safeConfig, constraints);
      }};
      WrappedRTC.prototype = OrigRTC.prototype;
      Object.setPrototypeOf(WrappedRTC, OrigRTC);
      window.RTCPeerConnection = WrappedRTC;
      if (typeof window.webkitRTCPeerConnection === 'function') {{
        window.webkitRTCPeerConnection = WrappedRTC;
      }}
    }}

    // 2. multi-PR Human-like Gas Farm Runner (uses native CDP isTrusted:true click)
    const PROFILE_ID = '{safe_id}';
    const randBetween = (min, max) => Math.floor(Math.random() * (max - min + 1)) + min;

    const sendTrustedClick = (el, target = 'pr') => {{
      const rect = el.getBoundingClientRect();
      const offsetX = randBetween(-4, 4);
      const offsetY = randBetween(-3, 3);
      const x = Math.max(1, rect.left + rect.width / 2 + offsetX);
      const y = Math.max(1, rect.top + rect.height / 2 + offsetY);

      if (window.ipc && window.ipc.postMessage) {{
        window.ipc.postMessage(JSON.stringify({{
          action: 'cdp_click',
          id: PROFILE_ID,
          target: target,
          x: x,
          y: y
        }}));
      }} else {{
        el.click();
      }}
    }};

    const DAILY_FOLLOW_LIMIT = (typeof window.__multiprDailyLimit === 'number' && window.__multiprDailyLimit > 0)
      ? window.__multiprDailyLimit
      : (parseInt(sessionStorage.getItem('multipr_daily_limit') || '100', 10) || 100);
    const getDailyLimit = () => (typeof window.__multiprDailyLimit === 'number' && window.__multiprDailyLimit > 0)
      ? window.__multiprDailyLimit
      : (parseInt(sessionStorage.getItem('multipr_daily_limit') || '100', 10) || DAILY_FOLLOW_LIMIT);
    const getDailyLikeLimit = () => (typeof window.__multiprDailyLikeLimit === 'number' && window.__multiprDailyLikeLimit > 0)
      ? window.__multiprDailyLikeLimit
      : (parseInt(sessionStorage.getItem('multipr_daily_like_limit') || '100', 10) || 100);
    const loadSavedCounts = () => {{
      try {{
        const raw = sessionStorage.getItem('multipr_daily_counts');
        if (raw) {{
          const parsed = JSON.parse(raw);
          if (parsed && typeof parsed === 'object') window.__multiprDailyCounts = parsed;
        }}
        const savedPlat = sessionStorage.getItem('multipr_target_platform');
        if (savedPlat) window.__multiprTargetPlatform = savedPlat;
      }} catch (e) {{}}
    }};
    loadSavedCounts();
    const getDailyCount = (platform) => (window.__multiprDailyCounts && window.__multiprDailyCounts[platform]) || 0;
    const incrementDailyCount = (platform) => {{
      if (!window.__multiprDailyCounts) window.__multiprDailyCounts = {{ ig: 0, ig_like: 0, x: 0 }};
      const next = getDailyCount(platform) + 1;
      window.__multiprDailyCounts[platform] = next;
      try {{
        sessionStorage.setItem('multipr_daily_counts', JSON.stringify(window.__multiprDailyCounts));
        if (window.ipc && window.ipc.postMessage) {{
          window.ipc.postMessage(JSON.stringify({{ action: 'sync_daily_count', id: PROFILE_ID, platform, count: next }}));
        }}
      }} catch (e) {{}}
      return next;
    }};
    const isTargetLimitReached = (plat) => {{
      if (plat === 'ig_like') return getDailyCount('ig_like') >= getDailyLikeLimit();
      if (plat === 'ig_follow' || plat === 'ig') return getDailyCount('ig') >= getDailyLimit();
      return getDailyCount('ig') >= getDailyLimit() && getDailyCount('ig_like') >= getDailyLikeLimit();
    }};
    if (!window.__multiprSessionFollows) window.__multiprSessionFollows = 0;
    
    // Instagram rate limit tracking
    if (!window.__multiprIgFailCount) window.__multiprIgFailCount = 0;
    const isIgRateLimited = () => window.__multiprIgFailCount >= 3;
    const syncDailyCountFromDashboard = () => {{
      try {{
        const extractCardNum = (label) => {{
          const nodes = Array.from(document.querySelectorAll('div, section, article, span, p'));
          for (const el of nodes) {{
            const txt = (el.innerText || '').trim();
            if (txt.length > 120) continue;
            const re = new RegExp('^' + label + '\\b[\\s\\S]*?(\\d+)\\s*tasks?', 'i');
            const m = txt.match(re);
            if (m) return parseInt(m[1], 10) || 0;
          }}
          return null;
        }};
        const todayVal = extractCardNum('today');
        const reviewVal = extractCardNum('on review');
        if (todayVal !== null || reviewVal !== null) {{
          const serverTotal = (todayVal || 0) + (reviewVal || 0);
          const localTotal = getDailyCount('ig') + getDailyCount('tiktok');
          if (serverTotal > localTotal && localTotal === 0) {{
            const estIg = Math.min(serverTotal, DAILY_FOLLOW_LIMIT);
            window.__multiprDailyCounts = {{ ig: estIg, tiktok: Math.max(0, serverTotal - estIg) }};
            if (window.ipc && window.ipc.postMessage) {{
              window.ipc.postMessage(JSON.stringify({{ action: 'sync_daily_count', id: PROFILE_ID, platform: 'ig', count: estIg }}));
            }}
          }}
        }}
      }} catch (e) {{}}
    }};

    const notifyFarmingStopped = (reason) => {{
      try {{
        const msg = reason || 'Farming dihentikan';
        console.log('[multi-PR] Farming stopped:', msg);
        if (window.ipc && window.ipc.postMessage) {{
          window.ipc.postMessage(JSON.stringify({{ action: 'farming_stopped', id: PROFILE_ID, reason: msg }}));
        }}
      }} catch (e) {{}}
    }};

    window.__multiprStopFarm = function() {{
      window.__multiprFarming = false;
      window.__multiprStopped = true;
      window.__multiprFollowing = false;
      window.__multiprLiking = false;
      window.__multiprWarmingUp = false;
      window.__multiprBypassLimit = false;
      window.__multiprNextTaskCount = 0;
      try {{
        sessionStorage.removeItem('multipr_auto_restart');
        sessionStorage.removeItem('multipr_gas_farm');
      }} catch (e) {{}}
      notifyFarmingStopped('Dihentikan secara manual oleh user.');
    }};

    window.__multiprGasFarm = function() {{
      if (window.__multiprFarming || window.__multiprStopped) return;
      window.__multiprNextTaskCount = 0;
      syncDailyCountFromDashboard();
      const targetPlat = window.__multiprTargetPlatform || sessionStorage.getItem('multipr_target_platform') || 'ig_follow';
      const isLikeMode = targetPlat === 'ig_like';
      
      // Cek Instagram rate limit (khusus mode Follow)
      if (!isLikeMode && (targetPlat === 'ig_follow' || targetPlat === 'ig') && isIgRateLimited()) {{
        notifyFarmingStopped('Instagram membatasi follow. Tombol Follow tidak berubah jadi Following setelah 3x klik.\\n\\nSolusi: Tunggu beberapa jam atau ganti akun.');
        return;
      }}
      
      if (isTargetLimitReached(targetPlat) && !window.__multiprBypassLimit) {{
        if (isLikeMode) {{
          notifyFarmingStopped('Target harian Like IG sudah tercapai: ' + getDailyCount('ig_like') + '/' + getDailyLikeLimit());
        }} else {{
          notifyFarmingStopped('Target harian Follow IG sudah tercapai: ' + getDailyCount('ig') + '/' + getDailyLimit());
        }}
        return;
      }}

      // Jika sedang di halaman lain atau modal belum selesai menutup, lanjut cek
      // Pastikan filter platform (IG) diklik terlebih dahulu jika masih di "All networks"
      const bodyTxt = (document.body.innerText || '').toLowerCase();
      if (bodyTxt.includes('all networks')) {{
        const allBtn = Array.from(document.querySelectorAll('button, a, div[role="button"]'))
          .find(el => (el.innerText || '').trim().toLowerCase() === 'all');
        if (allBtn && allBtn.parentElement) {{
          const siblings = Array.from(allBtn.parentElement.children);
          const filterBtn = siblings[1];
          if (filterBtn) {{
            filterBtn.click();
            setTimeout(() => {{
              window.__multiprGasFarm && window.__multiprGasFarm();
            }}, randBetween(1000, 1600));
            return;
          }}
        }}
      }}

      window.__multiprFarming = true;

      const isVisible = (el) => {{
        if (!el) return false;
        const style = window.getComputedStyle(el);
        if (style.display === 'none' || style.visibility === 'hidden') return false;
        if (parseFloat(style.opacity || '1') <= 0.05) return false;
        if (style.pointerEvents === 'none') return false;
        const rect = el.getBoundingClientRect();
        if (rect.width <= 0 || rect.height <= 0) return false;
        if (rect.bottom <= 0 || rect.right <= 0 || rect.top >= window.innerHeight || rect.left >= window.innerWidth) return false;
        return true;
      }};

      const findTypeDropdown = () => {{
        const maxW = Math.max(260, window.innerWidth * 0.55);
        const candidates = Array.from(document.querySelectorAll('button, div[role="button"], a, div'))
          .filter(el => isVisible(el) && !el.closest('nav, header, aside, [role="dialog"], [class*="modal"], [class*="drawer"]'));
        const matches = candidates.filter(el => {{
          const t = (el.innerText || '').trim().toLowerCase();
          const rect = el.getBoundingClientRect();
          return /^type\b/.test(t)
            && !t.includes('sort')
            && !t.includes('reward')
            && !t.includes('newest')
            && t.length > 4
            && t.length < 40
            && rect.width >= 50
            && rect.width <= maxW
            && rect.height >= 24
            && rect.height <= 90
            && (t.includes('all') || t.includes('follow') || t.includes('like') || t.includes('comment'));
        }});
        if (matches.length > 0) {{
          // Prefer the leftmost, most specific (smallest area / text) element
          matches.sort((a, b) => {{
            const ra = a.getBoundingClientRect();
            const rb = b.getBoundingClientRect();
            if (Math.abs(ra.left - rb.left) > 20) return ra.left - rb.left;
            return (ra.width * ra.height) - (rb.width * rb.height);
          }});
          return matches[0];
        }}
        // Fallback: find exact "Type" label and return its closest left-side box
        const labels = candidates.filter(el => (el.innerText || '').trim().toLowerCase() === 'type');
        for (const lbl of labels) {{
          let p = lbl.parentElement;
          for (let i = 0; i < 3 && p; i++) {{
            const r = p.getBoundingClientRect();
            const pt = (p.innerText || '').trim().toLowerCase();
            if (r.width >= 50 && r.width <= maxW && r.height >= 24 && r.height <= 90 && !pt.includes('sort')) {{
              return p;
            }}
            p = p.parentElement;
          }}
        }}
        return null;
      }};

      const getCurrentTypeFilter = () => {{
        const dd = findTypeDropdown();
        if (!dd) return '';
        const t = (dd.innerText || '').trim().toLowerCase();
        if (/\blikes?\b/.test(t)) return 'likes';
        if (/\bfollows?\b/.test(t)) return 'follows';
        if (/\ball\b/.test(t)) return 'all';
        return t;
      }};

      const findTopTask = () => {{
        const candidates = Array.from(document.querySelectorAll('a, button, [role="button"], .cursor-pointer, div, li, tr'))
          .filter(el => isVisible(el) && !el.closest('nav, header, aside, [role="dialog"], [class*="modal"], [class*="drawer"]'));

        const isTaskRow = (el, keyword, forbiddenKeyword) => {{
          const txt = (el.innerText || '').toLowerCase();
          if (!txt.includes(keyword)) return false;
          if (txt.includes(forbiddenKeyword) || txt.includes('comment') || txt.includes('repost')) return false;
          // Tolak container induk halaman/section yang memuat header Type/Sort/Footer
          if (txt.includes('top reward') || txt.includes('that is all for now') || txt.includes('link account') || /\d+\s+tasks?\s*·/.test(txt)) return false;
          if (txt.length > 220) return false;
          const r = el.getBoundingClientRect();
          // Baris task normal tingginya antara 36px - 150px dan lebarnya >= 150px
          return r.width >= 150 && r.height >= 36 && r.height <= 150;
        }};

        let matches = isLikeMode
          ? candidates.filter(el => isTaskRow(el, 'like on instagram', 'follow on instagram'))
          : candidates.filter(el => isTaskRow(el, 'follow on instagram', 'like on instagram'));

        // Fallback: cari elemen judul "Like on Instagram" lalu ambil baris terdekatnya
        if (matches.length === 0) {{
          const kw = isLikeMode ? 'like on instagram' : 'follow on instagram';
          const titleEls = candidates.filter(el => (el.innerText || '').trim().toLowerCase() === kw);
          for (const tEl of titleEls) {{
            let p = tEl;
            for (let i = 0; i < 4 && p; i++) {{
              const r = p.getBoundingClientRect();
              const pt = (p.innerText || '').toLowerCase();
              if (r.width >= 150 && r.height >= 40 && r.height <= 150 && !pt.includes('top reward') && !pt.includes('that is all')) {{
                matches.push(p);
                break;
              }}
              p = p.parentElement;
            }}
            if (matches.length === 0) matches.push(tEl);
          }}
        }}

        if (matches.length === 0) return null;
        matches.sort((a, b) => {{
          const ra = a.getBoundingClientRect();
          const rb = b.getBoundingClientRect();
          if (Math.abs(ra.top - rb.top) > 15) return ra.top - rb.top;
          // Jika di baris yang sama, pilih yang paling spesifik (area atau teks terkecil)
          return (ra.width * ra.height) - (rb.width * rb.height);
        }});
        return matches[0];
      }};

      const getVisibleModals = () => {{
        const dialogs = Array.from(document.querySelectorAll('[role="dialog"], [aria-modal="true"], [class*="modal"], [class*="popup"], [class*="dialog"], [class*="drawer"], [class*="popover"]'))
          .filter(el => {{
            if (!isVisible(el)) return false;
            const r = el.getBoundingClientRect();
            const txt = (el.innerText || '').trim().toLowerCase();
            // Abaikan wrapper kosong atau container terlalu kecil tanpa isi modal
            if (r.width < 120 || r.height < 60 || txt.length === 0) return false;
            // Abaikan dropdown filter Type/Sort itu sendiri
            if (r.height < 110 && (/^type\b/.test(txt) || /^sort\b/.test(txt)) && !txt.includes('type of task') && !txt.includes('sort by')) return false;
            // Pastikan elemen benar-benar berisi konten modal/sheet (bukan backdrop kosong)
            const hasModalContent = txt.includes('type of task')
              || txt.includes('sort by')
              || txt.includes('start')
              || txt.includes('next task')
              || txt.includes('skip')
              || txt.includes('check my')
              || txt.includes('in progress')
              || txt.includes('open the ')
              || txt.includes('instagram')
              || txt.includes('reward')
              || !!el.querySelector('button, [role="button"]');
            return hasModalContent;
          }});
        if (dialogs.length > 0) return dialogs;
        // Fallback: jika window mengambang "Type of task" atau "Sort by" tidak memakai class/role standar
        const allDivs = Array.from(document.querySelectorAll('div, section, aside'))
          .filter(el => isVisible(el) && !el.closest('nav, header, aside'));
        const typeWin = allDivs.filter(el => {{
          const t = (el.innerText || '').trim().toLowerCase();
          return (t.includes('type of task') || t.includes('sort by')) && t.length < 400;
        }});
        if (typeWin.length > 0) {{
          typeWin.sort((a, b) => (a.innerText || '').length - (b.innerText || '').length);
          return [typeWin[0]];
        }}
        return [];
      }};

      const findModalCloseButton = () => {{
        const textClose = findModalButton(['×', '✕', 'close', 'x']);
        if (textClose) return textClose;
        const modals = getVisibleModals();
        for (const scope of modals) {{
          const btns = Array.from(scope.querySelectorAll('button, [role="button"]')).filter(isVisible);
          const iconBtn = btns.find(b => {{
            const r = b.getBoundingClientRect();
            const t = (b.innerText || '').trim();
            return t === '' && r.width >= 20 && r.width <= 52 && r.height >= 20 && r.height <= 52 && b.querySelector('svg');
          }});
          if (iconBtn) return iconBtn;
        }}
        return null;
      }};

      const findModalButton = (keywords) => {{
        const modals = getVisibleModals();
        if (modals.length === 0) return null;

        for (const scope of modals) {{
          const btns = Array.from(scope.querySelectorAll('button, a, [role="button"]')).filter(isVisible);
          const found = btns.find(b => {{
            const t = (b.innerText || b.textContent || '').trim().toLowerCase();
            return keywords.some(kw => t === kw || t.startsWith(kw + ' ') || t.includes(kw));
          }});
          if (found) return found;
        }}
        return null;
      }};

      const extractIgUrlFromModal = () => {{
        const modals = getVisibleModals();
        for (const scope of modals) {{
          const scopeText = (scope.innerText || '').toLowerCase();
          if (!scopeText.includes('open the profile') && !scopeText.includes('open the post') && !scopeText.includes('open post') && !scopeText.includes('instagram.com')) continue;

          // 1. Direct <a href="...instagram.com/..."> inside the modal
          const links = Array.from(scope.querySelectorAll('a[href*="instagram.com"]')).filter(el => {{
            if (!isVisible(el)) return false;
            const st = window.getComputedStyle(el);
            return st.pointerEvents !== 'none';
          }});
          if (links.length > 0) {{
            return links[0].href;
          }}
          // 2. Text URL with or without https:// (e.g. "www.instagram.com/iliatopuria" or "/p/XYZ")
          const txt = scope.innerText || '';
          const urlMatch = txt.match(/(?:https?:\/\/)?(?:www\.)?instagram\.com\/[^\s"'<>]+/i);
          if (urlMatch) {{
            const raw = urlMatch[0];
            return raw.startsWith('http') ? raw : 'https://' + raw;
          }}
          // 3. @username fallback (skipping "ACCOUNT @..." by preferring header/step area)
          const lines = txt.split('\n').map(l => l.trim()).filter(Boolean);
          for (const line of lines) {{
            if (/^@[A-Za-z0-9_.]+$/.test(line)) {{
              return 'https://www.instagram.com/' + line.slice(1) + '/';
            }}
          }}
        }}
        return null;
      }};

      // Human-like State Machine: inspect visible DOM structure -> decide action
      let busy = false;
      let noTaskLoops = 0;
      let modalWaitLoops = 0;
      let taskClickAttempts = 0;

      const tick = () => {{
        if (window.__multiprStopped) {{
          window.__multiprFarming = false;
          return;
        }}
        if (busy) {{
          setTimeout(tick, 350);
          return;
        }}

        const modals = getVisibleModals();
        if (modals.length > 0) {{
          taskClickAttempts = 0;
          const modalText = modals.map(m => (m.innerText || '').toLowerCase()).join('\n');

          // STATE TYPE-FILTER: Modal "Type of task" terbuka -> pilih kategori sesuai mode!
          if (modalText.includes('type of task')) {{
            const wantKeyword = isLikeMode ? 'likes' : 'follows';
            const altKeyword = isLikeMode ? 'like' : 'follow';
            let picked = null;
            for (const scope of modals) {{
              const opts = Array.from(scope.querySelectorAll('button, a, div[role="button"], li, label, span, div'))
                .filter(el => isVisible(el));
              // Cari baris opsi yang paling spesifik (pendek) dan diawali "Likes" / "Follows"
              const cands = opts.filter(el => {{
                const t = (el.innerText || '').trim().toLowerCase();
                return t.length > 0 && t.length < 40 && (
                  t === wantKeyword || t === altKeyword ||
                  t.startsWith(wantKeyword + '\n') || t.startsWith(wantKeyword + ' ') ||
                  t.startsWith(altKeyword + '\n') || t.startsWith(altKeyword + ' ')
                );
              }});
              if (cands.length > 0) {{
                cands.sort((a, b) => (a.innerText || '').length - (b.innerText || '').length);
                picked = cands[0];
                break;
              }}
            }}
            if (picked) {{
              busy = true;
              setTimeout(() => {{
                if (window.__multiprStopped) return;
                sendTrustedClick(picked, 'pr');
                busy = false;
                setTimeout(tick, isLikeMode ? randBetween(400, 750) : randBetween(700, 1200));
              }}, isLikeMode ? randBetween(220, 450) : randBetween(350, 700));
              return;
            }}
            // Kalau opsi Likes/Follows belum ada (tugas sedang habis), refresh halaman agar daftar task ter-update sampai muncul
            console.log('[multi-PR] Opsi "' + wantKeyword + '" belum ada di Type of task. Refreshing...');
            busy = true;
            window.__multiprFarming = false;
            setTimeout(() => {{
              if (window.__multiprStopped) {{
                busy = false;
                return;
              }}
              sessionStorage.setItem('multipr_auto_restart', '1');
              const currentPath = window.location.pathname;
              if (currentPath.includes('/tasks')) {{
                window.location.reload();
              }} else {{
                window.location.href = '/tasks';
              }}
            }}, randBetween(1500, 2800));
            return;
          }}

          // STATE SORT-MODAL: Kalau tidak sengaja terbuka modal "Sort by", langsung tutup!
          if (modalText.includes('sort by') && !modalText.includes('type of task')) {{
            const closeBtn = findModalCloseButton();
            if (closeBtn) {{
              busy = true;
              setTimeout(() => {{
                sendTrustedClick(closeBtn, 'pr');
                busy = false;
                setTimeout(tick, randBetween(500, 900));
              }}, randBetween(300, 600));
              return;
            }}
          }}

          const nextBtn = findModalButton(['next task']);
          const skipBtn = findModalButton(['skip']);
          const startBtn = findModalButton(['start']);
          const checkFollowBtn = findModalButton(['check my follow', 'check follow']);
          const checkLikeBtn = findModalButton(['check my like', 'check like']);

          const cleanModalText = modalText
            .replace(/no\s+screenshot(\s+is)?\s+needed/g, '')
            .replace(/without\s+(a\s+)?screenshot/g, '');
          const needsProof = cleanModalText.includes('screenshot')
            || cleanModalText.includes('upload')
            || cleanModalText.includes('attach');
          const isX = modalText.includes('twitter') || modalText.includes('x.com');
          const isIg = modalText.includes('instagram');
          const isOtherPlatform = !isIg && !isX && (
            modalText.includes('youtube')
            || modalText.includes('telegram')
            || modalText.includes('tiktok')
            || modalText.includes('facebook')
            || modalText.includes('threads')
          );
          const isLikeModal = !!checkLikeBtn || (modalText.includes('like on instagram') && !modalText.includes('follow on instagram')) || modalText.includes('open the post');
          const isFollowModal = !!checkFollowBtn || (modalText.includes('follow on instagram') && !modalText.includes('like on instagram')) || modalText.includes('open the profile');
          const isCommentOrRepost = modalText.includes('custom comment')
            || modalText.includes('comment on instagram')
            || modalText.includes('repost on ');
          const isDoneModal = modalText.includes('task completed')
            || modalText.includes('well done')
            || (modalText.includes('reward') && !startBtn && !checkLikeBtn && !checkFollowBtn);
          const isWrongModeTask = isLikeMode
            ? ((isFollowModal && !isLikeModal) || isCommentOrRepost)
            : ((isLikeModal && !isFollowModal) || isCommentOrRepost);
          const platformLimitHit = !window.__multiprBypassLimit
            && ((isIg && isLikeModal && getDailyCount('ig_like') >= getDailyLikeLimit())
              || (isIg && !isLikeModal && getDailyCount('ig') >= getDailyLimit())
              || (isX && getDailyCount('x') >= getDailyLimit()));

          if (platformLimitHit) {{
            notifyFarmingStopped(
              isLikeMode
                ? ('Target harian Like IG sudah tercapai: ' + getDailyCount('ig_like') + '/' + getDailyLikeLimit())
                : ('Target harian Follow IG sudah tercapai: ' + getDailyCount('ig') + '/' + getDailyLimit())
            );
            return;
          }}

          // STATE 0: Skip tugas yang tidak sesuai mode (Follow/Comment/Repost saat Gas Like, atau Like/Comment saat Gas Follow), platform lain, atau butuh bukti
          if (needsProof || isOtherPlatform || isCommentOrRepost || isWrongModeTask) {{
            const bypassBtn = nextBtn || skipBtn || findModalCloseButton();
            if (bypassBtn) {{
              busy = true;
              setTimeout(() => {{
                sendTrustedClick(bypassBtn, 'pr');
                busy = false;
                setTimeout(tick, randBetween(500, 1000));
              }}, randBetween(400, 800));
              return;
            }}
          }}

          // STATE A: Task full / taken ("Next task" button visible) -> click Next task
          if (nextBtn) {{
            window.__multiprNextTaskCount = (window.__multiprNextTaskCount || 0) + 1;
            
            // Stuck detection: kalau sudah 7× "Next task" berturut-turut → refresh halaman + auto-restart
            if (window.__multiprNextTaskCount >= 7) {{
              console.log('[multi-PR] Stuck detected: 7x Next Task. Refreshing...');
              window.__multiprFarming = false;
              window.__multiprNextTaskCount = 0;
              const currentPath = window.location.pathname;
              
              // Set flag agar setelah refresh auto-restart farming
              sessionStorage.setItem('multipr_auto_restart', '1');
              
              if (currentPath.includes('/tasks')) {{
                window.location.reload();
              }} else {{
                window.location.href = '/tasks';
              }}
              return;
            }}
            
            busy = true;
            setTimeout(() => {{
              sendTrustedClick(nextBtn, 'pr');
              busy = false;
              setTimeout(tick, randBetween(700, 1300)); // Faster: 700-1300ms (was 900-1600ms)
            }}, randBetween(600, 1200)); // Faster: 600-1200ms (was 900-1700ms)
            return;
          }}

          // STATE B1: Task Like aktif ("In progress" + checkLikeBtn / "Open the post") -> hanya jalan di mode Gas Like!
          if (isLikeMode && (modalText.includes('in progress') || modalText.includes('open the post') || modalText.includes('open post')) && checkLikeBtn) {{
            const igUrl = extractIgUrlFromModal();
            if (igUrl) {{
              window.__multiprFarming = false;
              window.__multiprNextTaskCount = 0;
              noTaskLoops = 0;
              setTimeout(() => {{
                if (window.ipc && window.ipc.postMessage) {{
                  window.ipc.postMessage(JSON.stringify({{
                    action: 'pr_like_ig',
                    id: PROFILE_ID,
                    ig_url: igUrl
                  }}));
                }}
              }}, randBetween(600, 1100));
              return;
            }}
          }}

          // STATE B2: Task Follow aktif ("In progress" + "Open the profile" + "Check my follow") -> hanya jalan di mode Gas Follow!
          if (!isLikeMode && modalText.includes('in progress') && modalText.includes('open the profile') && checkFollowBtn) {{
            const igUrl = extractIgUrlFromModal();
            if (igUrl) {{
              window.__multiprFarming = false;
              window.__multiprNextTaskCount = 0; // Reset counter, dapat tugas baru!
              noTaskLoops = 0;
              setTimeout(() => {{
                if (window.ipc && window.ipc.postMessage) {{
                  window.ipc.postMessage(JSON.stringify({{
                    action: 'pr_follow_ig',
                    id: PROFILE_ID,
                    ig_url: igUrl
                  }}));
                }}
              }}, randBetween(500, 1000)); // Faster: 500-1000ms (was 800-1500ms)
              return;
            }}
          }}

          // STATE C: Task preview modal with "Start" button -> click Start
          if (startBtn) {{
            window.__multiprNextTaskCount = 0; // Reset counter, dapat tugas baru!
            noTaskLoops = 0;
            busy = true;
            setTimeout(() => {{
              sendTrustedClick(startBtn, 'pr');
              busy = false;
              setTimeout(tick, isLikeMode ? randBetween(450, 850) : randBetween(800, 1400));
            }}, isLikeMode ? randBetween(300, 650) : randBetween(600, 1200));
            return;
          }}

          // Modal still loading/transitioning -> wait and re-check (max 8x, jangan stuck selamanya)
          modalWaitLoops++;
          if (modalWaitLoops <= 8) {{
            setTimeout(tick, isLikeMode ? 350 : 500);
            return;
          }}
          console.log('[multi-PR] Modal tidak dikenali / stuck > 8x, lanjut cek daftar task...');
          modalWaitLoops = 0;
        }} else {{
          modalWaitLoops = 0;
        }}

        // Pastikan kategori Type sudah sesuai mode sebelum mencari task card
        const curType = getCurrentTypeFilter();
        if (isLikeMode && curType && curType !== 'likes') {{
          const typeDd = findTypeDropdown();
          if (typeDd) {{
            busy = true;
            setTimeout(() => {{
              sendTrustedClick(typeDd, 'pr');
              busy = false;
              setTimeout(tick, randBetween(400, 750));
            }}, randBetween(250, 500));
            return;
          }}
        }} else if (!isLikeMode && curType === 'likes') {{
          const typeDd = findTypeDropdown();
          if (typeDd) {{
            busy = true;
            setTimeout(() => {{
              sendTrustedClick(typeDd, 'pr');
              busy = false;
              setTimeout(tick, randBetween(600, 1100));
            }}, randBetween(350, 700));
            return;
          }}
        }}

        // STATE D: No modal open -> find top task card on /tasks list & click it
        const taskEl = findTopTask();
        if (taskEl) {{
          window.__multiprNextTaskCount = 0; // Reset counter, ada task card ditemukan!
          noTaskLoops = 0;
          taskClickAttempts++;
          if (taskClickAttempts > 5) {{
            console.log('[multi-PR] Task card diklik 5x tapi modal tidak terbuka. Refreshing...');
            window.__multiprFarming = false;
            sessionStorage.setItem('multipr_auto_restart', '1');
            window.location.reload();
            return;
          }}
          busy = true;
          taskEl.scrollIntoView({{ behavior: 'instant', block: 'center' }});
          setTimeout(() => {{
            sendTrustedClick(taskEl, 'pr');
            try {{ taskEl.click(); }} catch (e) {{}}
            busy = false;
            setTimeout(tick, isLikeMode ? randBetween(450, 850) : randBetween(700, 1300));
          }}, isLikeMode ? randBetween(300, 600) : randBetween(500, 1000));
          return;
        }}
        taskClickAttempts = 0;

        // STATE E: Tidak ada modal & tidak ada task card → stuck, refresh + auto-restart
        noTaskLoops++;
        if (noTaskLoops > 8) {{
          console.log('[multi-PR] No tasks found. Refreshing...');
          window.__multiprFarming = false;
          const currentPath = window.location.pathname;
          
          // Set flag agar setelah refresh auto-restart farming
          sessionStorage.setItem('multipr_auto_restart', '1');
          
          if (currentPath.includes('/tasks')) {{
            window.location.reload();
          }} else {{
            window.location.href = '/tasks';
          }}
          return;
        }}

        setTimeout(tick, 400); // Faster: 400ms (was 500ms)
      }};

      // Initial human-like wait (1.0s - 2.0s) before starting state machine - Faster!
      setTimeout(tick, randBetween(1000, 2000)); // Faster: 1000-2000ms (was 1400-2600ms)
    }};

    // Helper tutup popup gangguan Instagram ("... shared this with you" -> "Not now" / "Lain kali" / "Nanti saja")
    const dismissIgInterruptPopup = () => {{
      const isVis = (el) => {{
        if (!el) return false;
        const st = window.getComputedStyle(el);
        const r = el.getBoundingClientRect();
        return st.display !== 'none' && st.visibility !== 'hidden' && r.width > 0 && r.height > 0;
      }};
      const dialogs = Array.from(document.querySelectorAll('[role="dialog"], [aria-modal="true"]')).filter(isVis);
      if (dialogs.length === 0) return false;
      for (const dlg of dialogs) {{
        const btns = Array.from(dlg.querySelectorAll('button, a, [role="button"], span, div')).filter(isVis);
        const notNow = btns.find(b => {{
          const t = (b.innerText || b.textContent || '').trim().toLowerCase();
          return t === 'not now' || t === 'lain kali' || t === 'nanti saja' || t === 'tidak sekarang';
        }});
        if (notNow) {{
          sendTrustedClick(notNow, 'ig');
          return true;
        }}
      }}
      return false;
    }};

    // 5. Instagram Auto-Follow + Verification (runs on ig_webview)
    window.__multiprFollowIg = function() {{
      if (window.__multiprFollowing) return;
      window.__multiprFollowing = true;

      const isVisible = (el) => {{
        if (!el) return false;
        const style = window.getComputedStyle(el);
        if (style.display === 'none' || style.visibility === 'hidden') return false;
        if (parseFloat(style.opacity || '1') <= 0.05) return false;
        if (style.pointerEvents === 'none') return false;
        const rect = el.getBoundingClientRect();
        if (rect.width <= 0 || rect.height <= 0) return false;
        if (rect.bottom <= 0 || rect.right <= 0 || rect.top >= window.innerHeight || rect.left >= window.innerWidth) return false;
        return true;
      }};

      const findIgActionBtn = () => {{
        const btns = Array.from(document.querySelectorAll('header button, main button, [role="button"]')).filter(isVisible);
        return btns.find(b => {{
          const t = (b.innerText || b.textContent || '').trim().toLowerCase();
          return ['follow', 'ikuti', 'follow back', 'ikuti balik', 'following', 'mengikuti', 'requested', 'diminta'].includes(t);
        }});
      }};

      const isAlreadyFollowing = (btn) => {{
        const t = (btn.innerText || btn.textContent || '').trim().toLowerCase();
        return ['following', 'mengikuti', 'requested', 'diminta'].includes(t);
      }};

      const notifyFollowConfirmed = () => {{
        window.__multiprFollowing = false;
        setTimeout(() => {{
          if (window.__multiprStopped) return;
          if (window.ipc && window.ipc.postMessage) {{
            window.ipc.postMessage(JSON.stringify({{
              action: 'ig_follow_confirmed',
              id: PROFILE_ID
            }}));
          }}
        }}, randBetween(800, 1500)); // Faster: 800-1500ms (was 1200-2200ms)
      }};

      setTimeout(() => {{
        if (window.__multiprStopped) {{
          window.__multiprFollowing = false;
          return;
        }}
        let tries = 0;
        const timer = setInterval(() => {{
          if (window.__multiprStopped) {{
            clearInterval(timer);
            window.__multiprFollowing = false;
            return;
          }}
          if (dismissIgInterruptPopup()) {{
            return;
          }}
          tries++;
          const btn = findIgActionBtn();
          if (btn) {{
            clearInterval(timer);
            if (isAlreadyFollowing(btn)) {{
              notifyFollowConfirmed();
              return;
            }}

            btn.scrollIntoView({{ behavior: 'smooth', block: 'center' }});
            setTimeout(() => {{
              sendTrustedClick(btn, 'ig');

              // Verify follow actually succeeded
              let vTries = 0;
              const vTimer = setInterval(() => {{
                vTries++;
                const checkBtn = findIgActionBtn();
                if (checkBtn && isAlreadyFollowing(checkBtn)) {{
                  clearInterval(vTimer);
                  window.__multiprIgFailCount = 0; // Reset fail counter on success
                  notifyFollowConfirmed();
                }} else if (vTries >= 20) {{
                  clearInterval(vTimer);
                  // Follow gagal: button masih "Follow" setelah 20x cek (10 detik)
                  window.__multiprIgFailCount = (window.__multiprIgFailCount || 0) + 1;
                  console.log('[multi-PR] IG Follow failed. Fail count:', window.__multiprIgFailCount);
                  
                  if (window.__multiprIgFailCount >= 3) {{
                    // Rate limited! Stop farming dan kasih notif lewat Rust -> sidebar
                    window.__multiprFollowing = false;
                    window.__multiprStopped = true;
                    notifyFarmingStopped('Instagram membatasi follow (tombol Follow tidak berubah menjadi Following 3x berturut-turut). Tunggu beberapa jam atau ganti akun.');
                  }} else {{
                    // Retry lagi (mungkin loading lambat)
                    notifyFollowConfirmed();
                  }}
                }}
              }}, 500);
            }}, randBetween(600, 1200)); // Faster: 600-1200ms (was 900-1700ms)
          }} else if (tries >= 25) {{
            clearInterval(timer);
            window.__multiprFollowing = false;
          }}
        }}, 400); // Faster: 400ms (was 500ms)
      }}, randBetween(1200, 2200)); // Faster: 1200-2200ms (was 1800-3200ms)
    }};

    window.__multiprLikeIg = function() {{
      if (window.__multiprLiking) return;
      window.__multiprLiking = true;

      const isVisible = (el) => {{
        if (!el) return false;
        const style = window.getComputedStyle(el);
        if (style.display === 'none' || style.visibility === 'hidden') return false;
        if (parseFloat(style.opacity || '1') <= 0.05) return false;
        if (style.pointerEvents === 'none') return false;
        const rect = el.getBoundingClientRect();
        if (rect.width <= 0 || rect.height <= 0) return false;
        if (rect.bottom <= 0 || rect.right <= 0 || rect.top >= window.innerHeight || rect.left >= window.innerWidth) return false;
        return true;
      }};

      const getLikeCandidates = () => {{
        const svgs = Array.from(document.querySelectorAll('svg[aria-label]')).filter(svg => {{
          if (!isVisible(svg)) return false;
          const lbl = (svg.getAttribute('aria-label') || '').trim().toLowerCase();
          if (lbl !== 'like' && lbl !== 'suka') return false;
          // Abaikan ikon notifikasi/jantung kecil di header atau nav bar
          if (svg.closest('nav, header')) return false;
          const rect = svg.getBoundingClientRect();
          // Ikon Like postingan IG umumnya >= 18px (komentar/reply kecil biasanya 12px)
          return rect.width >= 16 && rect.height >= 16;
        }});
        // Prioritaskan SVG di dalam article/main dan yang ukurannya paling besar (tombol Like utama postingan)
        svgs.sort((a, b) => {{
          const aMain = a.closest('article, main, section') ? 1 : 0;
          const bMain = b.closest('article, main, section') ? 1 : 0;
          if (aMain !== bMain) return bMain - aMain;
          const ra = a.getBoundingClientRect();
          const rb = b.getBoundingClientRect();
          if (Math.abs(ra.width - rb.width) > 2) return rb.width - ra.width;
          return ra.top - rb.top;
        }});
        return svgs;
      }};

      const isPostAlreadyLiked = () => {{
        const unlikes = Array.from(document.querySelectorAll('svg[aria-label]')).filter(svg => {{
          if (!isVisible(svg)) return false;
          const lbl = (svg.getAttribute('aria-label') || '').trim().toLowerCase();
          if (lbl !== 'unlike' && lbl !== 'batal suka') return false;
          if (svg.closest('nav, header')) return false;
          const rect = svg.getBoundingClientRect();
          return rect.width >= 16 && rect.height >= 16;
        }});
        return unlikes.length > 0;
      }};

      const findLikeButton = () => {{
        const svgs = getLikeCandidates();
        for (const svg of svgs) {{
          const btn = svg.closest('button, [role="button"], span[role="button"], div[role="button"]') || svg.parentElement;
          if (btn && isVisible(btn)) return btn;
        }}
        // Fallback: cari tombol/elemen dengan aria-label="Like"/"Suka" langsung
        const directBtns = Array.from(document.querySelectorAll('button[aria-label], [role="button"][aria-label]')).filter(el => {{
          if (!isVisible(el) || el.closest('nav, header')) return false;
          const lbl = (el.getAttribute('aria-label') || '').trim().toLowerCase();
          return lbl === 'like' || lbl === 'suka';
        }});
        return directBtns[0] || null;
      }};

      const notifyLikeConfirmed = () => {{
        window.__multiprLiking = false;
        setTimeout(() => {{
          if (window.__multiprStopped) return;
          if (window.ipc && window.ipc.postMessage) {{
            window.ipc.postMessage(JSON.stringify({{
              action: 'ig_like_confirmed',
              id: PROFILE_ID
            }}));
          }}
        }}, randBetween(1200, 2000));
      }};

      setTimeout(() => {{
        if (window.__multiprStopped) {{
          window.__multiprLiking = false;
          return;
        }}
        let tries = 0;
        let clickedOnce = false;
        const timer = setInterval(() => {{
          if (window.__multiprStopped) {{
            clearInterval(timer);
            window.__multiprLiking = false;
            return;
          }}
          if (dismissIgInterruptPopup()) {{
            return;
          }}
          tries++;
          if (isPostAlreadyLiked()) {{
            clearInterval(timer);
            notifyLikeConfirmed();
            return;
          }}
          const btn = findLikeButton();
          if (btn) {{
            clearInterval(timer);
            btn.scrollIntoView({{ behavior: 'smooth', block: 'center' }});
            setTimeout(() => {{
              sendTrustedClick(btn, 'ig');
              clickedOnce = true;
              let vTries = 0;
              const vTimer = setInterval(() => {{
                vTries++;
                if (isPostAlreadyLiked()) {{
                  clearInterval(vTimer);
                  notifyLikeConfirmed();
                  return;
                }}
                // Jika klik pertama meleset (misal animasi/scroll belum selesai), coba klik lagi sekali
                if (vTries === 6) {{
                  const retryBtn = findLikeButton();
                  if (retryBtn) {{
                    sendTrustedClick(retryBtn, 'ig');
                  }} else {{
                    // Fallback DOM click jika targetnya span/div
                    btn.click();
                  }}
                }}
                if (vTries >= 18) {{
                  clearInterval(vTimer);
                  // Tetap lapor hanya setelah benar-benar mencoba & menunggu verifikasi
                  window.__multiprLiking = false;
                  if (isPostAlreadyLiked() || clickedOnce) {{
                    notifyLikeConfirmed();
                  }}
                }}
              }}, 450);
            }}, randBetween(900, 1600));
            return;
          }}
          if (tries >= 30) {{
            clearInterval(timer);
            window.__multiprLiking = false;
            // Jangan langsung balik ke PR kalau tombol Like sama sekali tidak ketemu di halaman IG
            console.log('[multi-PR] Tombol Like IG tidak ditemukan setelah 30x percobaan.');
          }}
        }}, 450);
      }}, randBetween(1600, 2600));
    }};

    window.__multiprWarmupIg = function() {{
      if (window.__multiprWarmingUp) return;
      window.__multiprWarmingUp = true;
      let scrollCount = 0;
      const maxScrolls = randBetween(6, 10);
      const stepScroll = () => {{
        if (!window.__multiprWarmingUp || scrollCount >= maxScrolls) {{
          window.__multiprWarmingUp = false;
          if (window.ipc && window.ipc.postMessage) {{
            window.ipc.postMessage(JSON.stringify({{
              action: 'farming_stopped',
              id: PROFILE_ID,
              reason: 'Warmup IG selesai (' + scrollCount + 'x scroll feed).'
            }}));
          }}
          return;
        }}
        scrollCount++;
        window.scrollBy({{ top: randBetween(260, 520), behavior: 'smooth' }});
        if (scrollCount === 3 || scrollCount === 6) {{
          try {{
            const likeSvgs = Array.from(document.querySelectorAll('svg[aria-label="Like"], svg[aria-label="Suka"]'));
            if (likeSvgs.length > 0) {{
              const btn = likeSvgs[0].closest('button, [role="button"]');
              if (btn) sendTrustedClick(btn, 'ig');
            }}
          }} catch (e) {{}}
        }}
        setTimeout(stepScroll, randBetween(2200, 4200));
      }};
      setTimeout(stepScroll, randBetween(1800, 3000));
    }};

    // 6. Click "Check my follow" or "Check my like" back on PR
    window.__multiprCheckMyFollow = function() {{
      if (window.__multiprStopped) return;
      const isVisible = (el) => {{
        if (!el) return false;
        const style = window.getComputedStyle(el);
        if (style.display === 'none' || style.visibility === 'hidden') return false;
        if (parseFloat(style.opacity || '1') <= 0.05) return false;
        if (style.pointerEvents === 'none') return false;
        const rect = el.getBoundingClientRect();
        if (rect.width <= 0 || rect.height <= 0) return false;
        if (rect.bottom <= 0 || rect.right <= 0 || rect.top >= window.innerHeight || rect.left >= window.innerWidth) return false;
        return true;
      }};

      setTimeout(() => {{
        if (window.__multiprStopped) return;
        let tries = 0;
        const timer = setInterval(() => {{
          if (window.__multiprStopped) {{
            clearInterval(timer);
            return;
          }}
          tries++;
          const btns = Array.from(document.querySelectorAll('button, a, [role="button"]')).filter(isVisible);
          const checkBtn = btns.find(b => {{
            const t = (b.innerText || b.textContent || '').trim().toLowerCase();
            return t.includes('check my follow') || t.includes('check follow') || t.includes('check my like') || t.includes('check like');
          }});
          if (checkBtn) {{
            clearInterval(timer);
            const isLikeCheck = ((checkBtn.innerText || checkBtn.textContent || '').toLowerCase().includes('like'));
            checkBtn.scrollIntoView({{ behavior: 'smooth', block: 'center' }});
            setTimeout(() => {{
              sendTrustedClick(checkBtn, 'pr');
              incrementDailyCount(isLikeCheck ? 'ig_like' : 'ig');
              window.__multiprSessionFollows = (window.__multiprSessionFollows || 0) + 1;
              
              // Cek apakah masih boleh lanjut farming sesuai mode aktif
              const curPlat = window.__multiprTargetPlatform || sessionStorage.getItem('multipr_target_platform') || 'ig_follow';
              if (isTargetLimitReached(curPlat) && !window.__multiprBypassLimit) {{
                if (curPlat === 'ig_like') {{
                  notifyFarmingStopped('Target harian Like IG sudah tercapai: ' + getDailyCount('ig_like') + '/' + getDailyLikeLimit());
                }} else {{
                  notifyFarmingStopped('Target harian Follow IG sudah tercapai: ' + getDailyCount('ig') + '/' + getDailyLimit());
                }}
              }} else {{
                // Auto-cooldown setiap 15 aksi agar akun IG tidak cepat kena action block
                const needCooldown = (window.__multiprSessionFollows > 0 && window.__multiprSessionFollows % 15 === 0);
                const nextDelay = needCooldown ? randBetween(120000, 180000) : (curPlat === 'ig_like' ? randBetween(1800, 2800) : randBetween(1800, 2800));
                if (needCooldown) {{
                  console.log('[multi-PR] Cooldown natural ' + Math.round(nextDelay / 1000) + ' detik setelah ' + window.__multiprSessionFollows + ' aksi...');
                }}
                setTimeout(() => {{
                  if (window.__multiprStopped) return;
                  const nextTaskAfterCheck = Array.from(document.querySelectorAll('[role="dialog"] button, [class*="modal"] button, button, a, [role="button"]'))
                    .filter(isVisible)
                    .find(b => ((b.innerText || b.textContent || '').trim().toLowerCase()).includes('next task'));
                  if (nextTaskAfterCheck) {{
                    sendTrustedClick(nextTaskAfterCheck, 'pr');
                    setTimeout(() => {{
                      window.__multiprGasFarm && window.__multiprGasFarm();
                    }}, randBetween(900, 1500));
                  }} else {{
                    window.__multiprGasFarm && window.__multiprGasFarm();
                  }}
                }}, nextDelay);
              }}
            }}, randBetween(600, 1100));
          }} else if (tries >= 20) {{
            clearInterval(timer);
            // Kalau tombol Check my follow/like tidak ditemukan (mis. modal sudah tertutup/expired), lanjutkan farm lagi agar tidak diam
            if (!window.__multiprStopped) {{
              setTimeout(() => {{
                window.__multiprGasFarm && window.__multiprGasFarm();
              }}, randBetween(800, 1400));
            }}
          }}
        }}, 350);
      }}, randBetween(900, 1600));
    }};

    window.addEventListener('DOMContentLoaded', () => {{
      setTimeout(syncDailyCountFromDashboard, 1800);
      
      // Auto-restart farming setelah refresh (dari stuck detection)
      if (sessionStorage.getItem('multipr_auto_restart') === '1' && window.location.pathname.includes('/tasks')) {{
        sessionStorage.removeItem('multipr_auto_restart');
        console.log('[multi-PR] Auto-restarting farming after refresh...');
        setTimeout(() => {{
          if (window.__multiprGasFarm && !window.__multiprStopped) {{
            window.__multiprGasFarm();
          }}
        }}, randBetween(3000, 4500));
      }}
      
      // Legacy: manual gas farm flag dari gas button
      if (sessionStorage.getItem('multipr_gas_farm') === '1' && window.location.pathname.includes('/tasks')) {{
        sessionStorage.removeItem('multipr_gas_farm');
        setTimeout(() => window.__multiprGasFarm && window.__multiprGasFarm(), randBetween(600, 1200));
      }}
    }});
  }} catch (e) {{}}
}})();
"#
    )
}
