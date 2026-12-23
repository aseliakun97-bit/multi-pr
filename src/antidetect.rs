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

    let (platform, max_touch, ua_mobile, ua_platform) =
        if user_agent.contains("iPhone") || user_agent.contains("iPad") {
            ("iPhone", 5, true, "iOS")
        } else if user_agent.contains("Android") {
            ("Linux armv8l", 5, true, "Android")
        } else if user_agent.contains("Macintosh") {
            ("MacIntel", 0, false, "macOS")
        } else {
            ("Win32", 0, false, "Windows")
        };

    let gpus = [
        ("Google Inc. (Intel)", "ANGLE (Intel, Intel(R) UHD Graphics 630 Direct3D11 vs_5_0 ps_5_0, D3D11)"),
        ("Google Inc. (NVIDIA)", "ANGLE (NVIDIA, NVIDIA GeForce GTX 1650 Direct3D11 vs_5_0 ps_5_0, D3D11)"),
        ("Google Inc. (AMD)", "ANGLE (AMD, AMD Radeon RX 580 Direct3D11 vs_5_0 ps_5_0, D3D11)"),
        ("Google Inc. (Intel)", "ANGLE (Intel, Intel(R) Iris(R) Xe Graphics Direct3D11 vs_5_0 ps_5_0, D3D11)"),
    ];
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
    if (navigator.userAgentData) {{
      const origUAD = navigator.userAgentData;
      const origGetHigh = origUAD.getHighEntropyValues ? origUAD.getHighEntropyValues.bind(origUAD) : null;
      const spoofedUAD = {{
        brands: origUAD.brands,
        mobile: {ua_mobile},
        platform: '{ua_platform}',
        getHighEntropyValues: async (hints) => {{
          const base = origGetHigh ? await origGetHigh(hints) : {{}};
          return Object.assign({{}}, base, {{ platform: '{ua_platform}', mobile: {ua_mobile} }});
        }},
        toJSON: () => ({{ brands: origUAD.brands, mobile: {ua_mobile}, platform: '{ua_platform}' }})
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

    // 1a. Deterministic per-profile Canvas & WebGL fingerprint noise
    const R_SHIFT = {canvas_r_shift};
    const G_SHIFT = {canvas_g_shift};
    if (R_SHIFT !== 0 || G_SHIFT !== 0) {{
      const origToDataURL = HTMLCanvasElement.prototype.toDataURL;
      const origGetImageData = CanvasRenderingContext2D.prototype.getImageData;
      const perturb = (data) => {{
        if (!data || data.length < 4) return;
        data[0] = (data[0] + R_SHIFT + 256) & 255;
        data[1] = (data[1] + G_SHIFT + 256) & 255;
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
              const img = origGetImageData.call(cctx, 0, 0, 1, 1);
              perturb(img.data);
              cctx.putImageData(img, 0, 0);
              return origToDataURL.apply(clone, args);
            }}
          }} catch (e) {{}}
        }}
        return origToDataURL.apply(this, args);
      }};
    }}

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

    const DAILY_FOLLOW_LIMIT = 50;
    const getDailyCount = (platform) => (window.__multiprDailyCounts && window.__multiprDailyCounts[platform]) || 0;
    const incrementDailyCount = (platform) => {{
      if (!window.__multiprDailyCounts) window.__multiprDailyCounts = {{ ig: 0, tiktok: 0 }};
      const next = getDailyCount(platform) + 1;
      window.__multiprDailyCounts[platform] = next;
      try {{
        if (window.ipc && window.ipc.postMessage) {{
          window.ipc.postMessage(JSON.stringify({{ action: 'sync_daily_count', id: PROFILE_ID, platform, count: next }}));
        }}
      }} catch (e) {{}}
      return next;
    }};
    const bothLimitsReached = () => getDailyCount('ig') >= DAILY_FOLLOW_LIMIT && getDailyCount('x') >= DAILY_FOLLOW_LIMIT;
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

    const notifyFarmingStopped = () => {{
      try {{
        if (window.ipc && window.ipc.postMessage) {{
          window.ipc.postMessage(JSON.stringify({{ action: 'farming_stopped', id: PROFILE_ID }}));
        }}
      }} catch (e) {{}}
    }};

    window.__multiprStopFarm = function() {{
      window.__multiprFarming = false;
      window.__multiprStopped = true;
      window.__multiprBypassLimit = false;
      window.__multiprNextTaskCount = 0;
      notifyFarmingStopped();
    }};

    window.__multiprGasFarm = function() {{
      if (window.__multiprFarming) return;
      window.__multiprStopped = false;
      window.__multiprNextTaskCount = 0;
      syncDailyCountFromDashboard();
      const targetPlat = window.__multiprTargetPlatform || 'ig';
      if (getDailyCount(targetPlat) >= DAILY_FOLLOW_LIMIT && !window.__multiprBypassLimit) {{
        const label = targetPlat === 'x' ? 'X (Twitter)' : 'Instagram';
        const lanjut = confirm('Batas harian 50 akun ' + label + ' sudah tercapai. Apakah Anda ingin tetap melanjutkan farming?');
        if (!lanjut) {{
          notifyFarmingStopped();
          return;
        }}
        window.__multiprBypassLimit = true;
      }}

      // Pastikan filter platform (IG / X) diklik terlebih dahulu jika masih di "All networks"
      const bodyTxt = (document.body.innerText || '').toLowerCase();
      if (bodyTxt.includes('all networks')) {{
        const allBtn = Array.from(document.querySelectorAll('button, a, div[role="button"]'))
          .find(el => (el.innerText || '').trim().toLowerCase() === 'all');
        if (allBtn && allBtn.parentElement) {{
          const siblings = Array.from(allBtn.parentElement.children);
          const targetIdx = targetPlat === 'x' ? 2 : 1;
          const filterBtn = siblings[targetIdx];
          if (filterBtn) {{
            filterBtn.click();
            setTimeout(() => {{
              window.__multiprGasFarm && window.__multiprGasFarm();
            }}, randBetween(1200, 1800));
            return;
          }}
        }}
      }}

      window.__multiprFarming = true;

      const isVisible = (el) => {{
        if (!el) return false;
        const style = window.getComputedStyle(el);
        const rect = el.getBoundingClientRect();
        return style.display !== 'none' && style.visibility !== 'hidden' && rect.width > 0 && rect.height > 0;
      }};

      const findTopTask = () => {{
        const candidates = Array.from(document.querySelectorAll('a, button, [role="button"], .cursor-pointer, div, li, tr'))
          .filter(el => isVisible(el) && !el.closest('nav, header, aside'));

        // Prefer smallest element containing "follow on instagram"
        let matches = candidates.filter(el => {{
          const txt = (el.innerText || '').toLowerCase();
          return txt.includes('follow on instagram') && txt.length < 300;
        }});

        if (matches.length === 0) {{
          // Fallback: any task card mentioning instagram/follow/like
          matches = candidates.filter(el => {{
            const txt = (el.innerText || '').toLowerCase();
            return (txt.includes('instagram') || txt.includes('follow')) && txt.length < 300;
          }});
        }}

        if (matches.length === 0) return null;
        matches.sort((a, b) => {{
          const ra = a.getBoundingClientRect();
          const rb = b.getBoundingClientRect();
          if (Math.abs(ra.top - rb.top) > 15) return ra.top - rb.top;
          return (a.innerText || '').length - (b.innerText || '').length;
        }});
        return matches[0];
      }};

      const getVisibleModals = () => {{
        return Array.from(document.querySelectorAll('[role="dialog"], [class*="modal"], [class*="popup"], [class*="dialog"], [class*="drawer"]'))
          .filter(isVisible);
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
          if (!scopeText.includes('open the profile')) continue;

          // 1. Direct <a href="...instagram.com/..."> inside the modal
          const links = Array.from(scope.querySelectorAll('a[href*="instagram.com"]')).filter(el => {{
            if (!isVisible(el)) return false;
            const st = window.getComputedStyle(el);
            return st.pointerEvents !== 'none';
          }});
          if (links.length > 0) {{
            return links[0].href;
          }}
          // 2. Text URL with or without https:// (e.g. "www.instagram.com/iliatopuria")
          const txt = scope.innerText || '';
          const urlMatch = txt.match(/(?:https?:\/\/)?(?:www\.)?instagram\.com\/[A-Za-z0-9_.-]+\/?/i);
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
      let steps = 0;
      const maxSteps = 35;

      const tick = () => {{
        if (window.__multiprStopped) {{
          window.__multiprFarming = false;
          return;
        }}
        steps++;
        if (steps > maxSteps) {{
          window.__multiprFarming = false;
          notifyFarmingStopped();
          return;
        }}
        if (busy) {{
          setTimeout(tick, 500);
          return;
        }}

        const modals = getVisibleModals();
        if (modals.length > 0) {{
          const modalText = modals.map(m => (m.innerText || '').toLowerCase()).join('\n');
          const nextBtn = findModalButton(['next task']);
          const skipBtn = findModalButton(['skip']);
          const startBtn = findModalButton(['start']);
          const checkFollowBtn = findModalButton(['check my follow']);

          const needsProof = modalText.includes('screenshot')
            || modalText.includes('upload')
            || modalText.includes('proof')
            || modalText.includes('bukti')
            || modalText.includes('attach');
          const isOtherPlatform = modalText.includes('youtube')
            || modalText.includes('telegram')
            || modalText.includes('tiktok')
            || modalText.includes('facebook')
            || modalText.includes('threads');
          const isX = modalText.includes('twitter') || modalText.includes('x.com');
          const isIg = modalText.includes('instagram');
          const platformLimitHit = !window.__multiprBypassLimit
            && ((isIg && getDailyCount('ig') >= DAILY_FOLLOW_LIMIT)
              || (isX && getDailyCount('x') >= DAILY_FOLLOW_LIMIT));
          const isNonFollowTask = (modalText.includes('like ') || modalText.includes('comment') || modalText.includes('repost'))
            && !modalText.includes('follow');

          // STATE 0: Skip non-follow tasks, unsupported platforms, proof-required tasks, or platform limit hit
          if (needsProof || isOtherPlatform || isNonFollowTask || platformLimitHit) {{
            const bypassBtn = nextBtn || skipBtn;
            if (bypassBtn) {{
              busy = true;
              setTimeout(() => {{
                sendTrustedClick(bypassBtn, 'pr');
                busy = false;
                setTimeout(tick, randBetween(900, 1600));
              }}, randBetween(800, 1500));
              return;
            }}
          }}

          // STATE A: Task full / taken ("Next task" button visible) -> click Next task
          if (nextBtn) {{
            window.__multiprNextTaskCount = (window.__multiprNextTaskCount || 0) + 1;
            
            // Stuck detection: kalau sudah 7× "Next task" berturut-turut → refresh halaman
            if (window.__multiprNextTaskCount >= 7) {{
              window.__multiprFarming = false;
              window.__multiprNextTaskCount = 0;
              const currentPath = window.location.pathname;
              if (currentPath.includes('/tasks')) {{
                window.location.reload();
              }} else {{
                window.location.href = '/tasks';
              }}
              // Setelah refresh, auto-restart farming dengan delay 4 detik
              setTimeout(() => {{
                if (window.__multiprGasFarm && !window.__multiprStopped) {{
                  window.__multiprGasFarm();
                }}
              }}, 4000);
              return;
            }}
            
            busy = true;
            setTimeout(() => {{
              sendTrustedClick(nextBtn, 'pr');
              busy = false;
              setTimeout(tick, randBetween(900, 1600));
            }}, randBetween(900, 1700));
            return;
          }}

          // STATE B: Task active ("In progress" + "Open the profile" + "Check my follow") -> go follow IG!
          if (modalText.includes('in progress') && modalText.includes('open the profile') && checkFollowBtn) {{
            const igUrl = extractIgUrlFromModal();
            if (igUrl) {{
              window.__multiprFarming = false;
              window.__multiprNextTaskCount = 0; // Reset counter, dapat tugas baru!
              incrementDailyCount('ig');
              setTimeout(() => {{
                if (window.ipc && window.ipc.postMessage) {{
                  window.ipc.postMessage(JSON.stringify({{
                    action: 'pr_follow_ig',
                    id: PROFILE_ID,
                    ig_url: igUrl
                  }}));
                }}
              }}, randBetween(800, 1500));
              return;
            }}
          }}

          // STATE C: Task preview modal with "Start" button -> click Start
          if (startBtn) {{
            window.__multiprNextTaskCount = 0; // Reset counter, dapat tugas baru!
            busy = true;
            setTimeout(() => {{
              sendTrustedClick(startBtn, 'pr');
              busy = false;
              setTimeout(tick, randBetween(1000, 1800));
            }}, randBetween(900, 1800));
            return;
          }}

          // Modal still loading/transitioning -> wait and re-check
          setTimeout(tick, 500);
          return;
        }}

        // STATE D: No modal open -> find top task card on /tasks list & click it
        const taskEl = findTopTask();
        if (taskEl) {{
          window.__multiprNextTaskCount = 0; // Reset counter, ada task card ditemukan!
          busy = true;
          taskEl.scrollIntoView({{ behavior: 'smooth', block: 'center' }});
          setTimeout(() => {{
            sendTrustedClick(taskEl, 'pr');
            busy = false;
            setTimeout(tick, randBetween(900, 1600));
          }}, randBetween(700, 1400));
          return;
        }}

        // STATE E: Tidak ada modal & tidak ada task card → stuck, coba refresh setelah beberapa detik
        if (steps > 8) {{
          window.__multiprFarming = false;
          const currentPath = window.location.pathname;
          if (currentPath.includes('/tasks')) {{
            window.location.reload();
          }} else {{
            window.location.href = '/tasks';
          }}
          // Auto-restart farming setelah refresh
          setTimeout(() => {{
            if (window.__multiprGasFarm && !window.__multiprStopped) {{
              window.__multiprGasFarm();
            }}
          }}, 4000);
          return;
        }}

        setTimeout(tick, 500);
      }};

      // Initial human-like wait (1.4s - 2.6s) before starting state machine
      setTimeout(tick, randBetween(1400, 2600));
    }};

    // 5. Instagram Auto-Follow + Verification (runs on ig_webview)
    window.__multiprFollowIg = function() {{
      if (window.__multiprFollowing) return;
      window.__multiprFollowing = true;

      const isVisible = (el) => {{
        if (!el) return false;
        const style = window.getComputedStyle(el);
        const rect = el.getBoundingClientRect();
        return style.display !== 'none' && style.visibility !== 'hidden' && rect.width > 0 && rect.height > 0;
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
          if (window.ipc && window.ipc.postMessage) {{
            window.ipc.postMessage(JSON.stringify({{
              action: 'ig_follow_confirmed',
              id: PROFILE_ID
            }}));
          }}
        }}, randBetween(1200, 2200));
      }};

      setTimeout(() => {{
        let tries = 0;
        const timer = setInterval(() => {{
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
                  notifyFollowConfirmed();
                }} else if (vTries >= 20) {{
                  clearInterval(vTimer);
                  window.__multiprFollowing = false;
                }}
              }}, 500);
            }}, randBetween(900, 1700));
          }} else if (tries >= 25) {{
            clearInterval(timer);
            window.__multiprFollowing = false;
          }}
        }}, 500);
      }}, randBetween(1800, 3200));
    }};

    // 6. Click "Check my follow" back on PR
    window.__multiprCheckMyFollow = function() {{
      const isVisible = (el) => {{
        if (!el) return false;
        const style = window.getComputedStyle(el);
        const rect = el.getBoundingClientRect();
        return style.display !== 'none' && style.visibility !== 'hidden' && rect.width > 0 && rect.height > 0;
      }};

      setTimeout(() => {{
        let tries = 0;
        const timer = setInterval(() => {{
          tries++;
          const btns = Array.from(document.querySelectorAll('button, a, [role="button"]')).filter(isVisible);
          const checkBtn = btns.find(b => {{
            const t = (b.innerText || b.textContent || '').trim().toLowerCase();
            return t.includes('check my follow') || t.includes('check follow');
          }});
          if (checkBtn) {{
            clearInterval(timer);
            checkBtn.scrollIntoView({{ behavior: 'smooth', block: 'center' }});
            setTimeout(() => {{
              sendTrustedClick(checkBtn, 'pr');
              if (!bothLimitsReached() || window.__multiprBypassLimit) {{
                setTimeout(() => {{
                  window.__multiprGasFarm && window.__multiprGasFarm();
                }}, randBetween(2500, 3800));
              }} else {{
                notifyFarmingStopped();
              }}
            }}, randBetween(600, 1200));
          }} else if (tries >= 20) {{
            clearInterval(timer);
          }}
        }}, 400);
      }}, randBetween(1000, 2000));
    }};

    window.addEventListener('DOMContentLoaded', () => {{
      setTimeout(syncDailyCountFromDashboard, 1800);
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
