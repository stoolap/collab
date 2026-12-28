// Copyright 2026 Stoolap Contributors
// SPDX-License-Identifier: Apache-2.0

// Evaluated in a separate world of the top frame. No state is stored in the DOM.
(first) => {
    let next = first;
    const ids = new WeakMap();
    const elements = new Map();
    const encoder = new TextEncoder();
    let before;
    const clip = (s) => (s.length > 120 ? `${s.slice(0, 120).replace(/[\uD800-\uDBFF]$/, '').toWellFormed()}…` : s.toWellFormed()).trim();
    const clean = (s) => String(s ?? '').toWellFormed().replace(/\s+/g, ' ').trim();
    const tag = (e) => e.localName || '';
    const role = (e) => {
        const value = e.getAttribute('role');
        return value ? clean(value).split(' ', 1)[0] : '';
    };
    const kind = (e) => role(e) || tag(e);
    const visible = (e) => e.checkVisibility({checkOpacity: true, checkVisibilityCSS: true}) && e.getClientRects().length > 0;
    const heading = (e) => /^h[1-6]$/.test(tag(e)) ? Number(tag(e)[1]) : role(e) === 'heading' ? Number(e.getAttribute('aria-level')) || 2 : 0;
    const controls = 'a[href],button,input:not([type=hidden]),select,textarea,summary,[contenteditable]:not([contenteditable=false]),' +
        '[role=button],[role=checkbox],[role=combobox],[role=link],[role=menuitem],[role=option],[role=radio],[role=slider],[role=switch],[role=tab],[role=textbox]';
    const captions = `${controls},h1,h2,h3,h4,h5,h6,[role=heading],iframe`;
    const title = (e) => {
        const labelled = (e.getAttribute('aria-labelledby') || '').split(/\s+/).map((id) => e.getRootNode().getElementById(id)?.textContent || '').join(' ');
        const labels = Array.from(e.labels || [], (label) => label.innerText).join(' ');
        const text = !e.matches('main,nav,form,dialog,table,[role=region]') && !e.isContentEditable ? e.innerText : '';
        return clip([labelled, e.getAttribute('aria-label'), labels, e.getAttribute('alt'), e.getAttribute('title'), e.getAttribute('placeholder'), text]
            .map(clean).find(Boolean) || '');
    };
    const notable = (e) => heading(e) || e.matches(
        `${controls},[tabindex],main,nav,form,dialog,table,iframe,section[aria-label],section[aria-labelledby],` +
        '[role=region][aria-label],[role=region][aria-labelledby],[role=dialog]'
    );

    const parts = (e) => e instanceof HTMLSlotElement ? e.assignedNodes({flatten: true}) : (e.shadowRoot || e).childNodes;
    // A paragraph or a code block can have all its text in inline children.
    const hasText = (e, deep = e.matches('p,pre,code')) => Array.prototype.some.call(parts(e), (node) => node.nodeType === Node.TEXT_NODE ? node.data.trim() :
        node instanceof Element && (deep || node instanceof HTMLSlotElement) && !notable(node) && hasText(node, deep));
    const prose = (e) => !e.matches('script,style,noscript') && hasText(e) &&!e.parentElement?.closest(captions);

    // Joins the text of an element and its inline children in page order.
    // Adds to `placed` each child that then needs no row of its own.
    function sentence(e, placed) {
        let text = '';
        let full = false;
        function put(part, whole) {
            if (full) return false;
            const { length } = clean(text + part);
            full = length > 120;
            if (full && whole) text = `${text.trimEnd()}…`;
            else text += part;
            return !(full && whole);
        }
        function collect(e) {
            for (const node of parts(e)) {
                if (node.nodeType === Node.TEXT_NODE) put(node.data);
                if (!(node instanceof Element)) continue;
                const { display, visibility } = getComputedStyle(node);
                if (display === 'none') continue;
                if (tag(node) === 'br' || !/^(inline|contents)/.test(display)) put(' ');
                else if (display === 'contents' ? visibility === 'visible' : visible(node)) {
                    if (!notable(node)) {
                        placed.add(node);
                        collect(node);
                    } else if (node.matches('a[href],button,[role=link],[role=button],[tabindex]')) {
                        // A state such as `disabled` needs the control's own row.
                        if (states(node).length) put(`[${id(node)}]`, true);
                        else if (put(`[${[id(node), kind(node), title(node)].join(' ').trim()}]`, true)) placed.add(node);
                    }
                }
            }
        }
        collect(e);
        return clip(clean(text));
    }

    function* walk(root) {
        if (root instanceof Element) yield root;
        const children = root instanceof HTMLSlotElement ? root.assignedElements({flatten: true}) : (root.shadowRoot || root).children;
        for (const e of children.length ? children : root.children) yield* walk(e);
    }

    function locate(target) {
        if (typeof target === 'number') {
            const e = elements.get(target)?.deref();
            if (!e?.isConnected || e.ownerDocument !== document) throw new Error('This element is no longer on the page. Read the page again.');
            return e;
        }
        // Search the composed tree, including open shadow roots, in page order.
        for (const e of walk(document)) if (e.matches(target)) return e;
        throw new Error('No element matches this selector. Read the page again.');
    }

    function id(e) {
        let n = ids.get(e);
        if (n === undefined) {
            n = next++;
            ids.set(e, n);
            elements.set(n, new WeakRef(e));
        }
        return n;
    }

    function states(e) {
        const state = [];
        for (const key of ['disabled', 'checked', 'selected', 'expanded']) {
            const aria = e.getAttribute('aria-' + key);
            if (['true', 'false', 'mixed'].includes(aria)) state.push(`${key}=${aria}`);
            else if (e[key] === true || (key === 'disabled' && e.matches(':disabled'))) state.push(key);
        }
        if (e instanceof HTMLInputElement && e.type === 'password') state.push(`length=${e.value.length}`);
        else if (e.matches('textarea,select,input:not([type=file]):not([type=hidden])')) state.push(`value=${JSON.stringify(clip(e.value))}`);
        return state;
    }

    function row(n, e, label) {
        const h = heading(e);
        return [`[${n}] ${h ? `h${h}` : kind(e)}`, ...(label ? [JSON.stringify(label)] : []), ...states(e)].join(' ');
    }

    function capture(root) {
        const rows = new Map();
        const placed = new Set();
        const add = (e) => {
            if (placed.has(e)) return;
            const named = notable(e);
            if (!(named || (!root && prose(e))) || !visible(e)) return;
            const n = id(e);
            const label = named ? title(e) : sentence(e, placed);
            if (named || label) rows.set(n, row(n, e, label));
        };
        if (root && heading(root)) {
            const level = heading(root);
            let within = false;
            for (const e of walk(document)) {
                if (e === root) within = true;
                else if (within && heading(e) && heading(e) <= level && visible(e)) break;
                if (within) add(e);
            }
        } else {
            for (const e of walk(root || document)) add(e);
        }
        return {url: location.href, title: document.title, rows};
    }

    function bounded(lines) {
        let total = 0;
        let limit = 0;
        for (const line of lines) {
            total += encoder.encode(line).length + 1;
            if (total <= 6000) limit++;
        }
        total = Math.max(0, total - 1);
        if (total <= 6000) return lines.join('\n');
        const cut = `[Outline cut. Full size: ${total} bytes. Read a section.]`;
        let used = encoder.encode(lines.slice(0, limit).join('\n')).length;
        while (limit && used + 1 + cut.length > 6000) used -= encoder.encode(lines[--limit]).length + 1;
        return [...lines.slice(0, limit), cut].join('\n');
    }

    function meta(page) {
        return [`Address: ${page.url}`, `Title: ${clip(clean(page.title))}`];
    }

    function read(target) {
        const root = target == null ? null : locate(target);
        const data = capture(root);
        const lines = root ? [] : meta(data);
        for (const value of data.rows.values()) lines.push(value);
        if (root) {
            const text = heading(root) ? sectionText(root) : visible(root) ? clean(root.innerText) : '';
            if (text) {
                lines.push('Section text:');
                for (const part of text.matchAll(/.{1,160}/gu)) lines.push(part[0]);
            }
        }
        return bounded(lines);
    }

    function screenshotRect(e) {
        if (!visible(e)) throw new Error('The target is not visible.');
        const r = e.getBoundingClientRect();
        if (!(r.width > 0 && r.height > 0)) throw new Error('The target has no area.');
        return {x: r.left + scrollX, y: r.top + scrollY, width: r.width, height: r.height};
    }

    function sectionText(root) {
        const level = heading(root);
        const walker = document.createTreeWalker(root.getRootNode(), NodeFilter.SHOW_TEXT | NodeFilter.SHOW_ELEMENT);
        walker.currentNode = root;
        const text = [];
        for (let n; (n = walker.nextNode());) {
            if (n instanceof Element) {
                if (heading(n) && heading(n) <= level && visible(n)) break;
            } else if (n.parentElement && !n.parentElement.matches('script,style') && visible(n.parentElement)) text.push(n.data);
        }
        return clean(text.join(' '));
    }

    function changes() {
        const after = capture(null);
        const prior = before;
        before = undefined;
        if (!prior) return bounded([...meta(after), ...after.rows.values()]);
        const lines = [];
        if (prior.url !== after.url) lines.push(...meta(after));
        else if (prior.title !== after.title) lines.push(meta(after)[1]);
        for (const [n, line] of prior.rows) if (!after.rows.has(n)) lines.push('- ' + line);
        for (const [n, line] of after.rows) {
            const prev = prior.rows.get(n);
            if (line !== prev) lines.push((prev === undefined ? '+ ' : '~ ') + line);
        }
        if (lines.length > 20 && lines.length >= after.rows.size) return bounded([...meta(after), ...after.rows.values()]);
        return bounded(lines);
    }

    function point(e) {
        if (!visible(e)) throw new Error('The target is not visible.');
        if (e.matches(':disabled,[aria-disabled=true]')) throw new Error('The target is disabled.');
        e.scrollIntoView({block: 'center', inline: 'center', behavior: 'instant'});
        if (!e.isConnected) throw new Error('The target left the page. Read the page again.');
        let top;
        for (const r of e.getClientRects()) {
            const l = Math.max(0, r.left), t = Math.max(0, r.top), w = Math.min(innerWidth, r.right) - l, h = Math.min(innerHeight, r.bottom) - t;
            if (w <= 0 || h <= 0) continue;
            const x = l + w / 2, y = t + h / 2;
            top = document.elementFromPoint(x, y);
            while (top?.shadowRoot) {
                const child = top.shadowRoot.elementFromPoint(x, y);
                if (!child || child === top) break;
                top = child;
            }
            for (let n = top; n; n = n.assignedSlot || n.parentElement || n.getRootNode().host) if (n === e) return [x, y];
        }
        throw new Error(top ? `The target is covered by ${kind(top)} ${JSON.stringify(title(top))}.` : 'The target is outside the visible area.');
    }

    function type(e, text) {
        if (e instanceof HTMLSelectElement) {
            const opts = Array.from(e.options);
            const chosen = opts.find((o) => o.value === text) || opts.find((o) => o.label === text);
            if (!chosen) throw new Error('No option has that value or label.');
            if (chosen.matches(':disabled')) throw new Error('The option is disabled.');
            point(e);
            e.selectedIndex = chosen.index;
            e.dispatchEvent(new Event('input', {bubbles: true, composed: true}));
            e.dispatchEvent(new Event('change', {bubbles: true}));
            return false;
        }
        if (!(e.isContentEditable || e.matches('textarea,input:is([type=text],[type=search],[type=tel],[type=url],[type=password],[type=email],[type=number],:not([type]))')) || e.readOnly) {
            throw new Error('The target is not an editable text field.');
        }
        point(e);
        e.focus();
        if (e.getRootNode().activeElement !== e) throw new Error('The target did not take focus. Read the page again.');
        if (e.isContentEditable) {
            const range = document.createRange();
            range.selectNodeContents(e);
            getSelection().removeAllRanges();
            getSelection().addRange(range);
        } else e.select();
        return true;
    }

    // Resolves true after 100 ms with no DOM change. Resolves false if the
    // page still changes after 400 ms.
    function stable() {
        return new Promise((resolve) => {
            const observed = new WeakSet();
            const started = performance.now();
            let timer;
            const observer = new MutationObserver(reset);
            function observe(root) {
                if (!observed.has(root)) {
                    observed.add(root);
                    observer.observe(root, {subtree: true, childList: true, attributes: true, characterData: true});
                }
            }
            function end(quiet) {
                observer.disconnect();
                resolve(quiet);
            }
            function reset() {
                clearTimeout(timer);
                if (performance.now() - started >= 400) return end(false);
                for (const e of walk(document)) if (e.shadowRoot) observe(e.shadowRoot);
                timer = setTimeout(end, 100, true);
            }
            observe(document);
            reset();
        });
    }

    return async (op, target, text) => {
        // Keep only IDs that might still refer to a live element.
        if (op === 'before' || op === 'read') {
            for (const [n, ref] of elements) if (!ref.deref()) elements.delete(n);
        }
        try {
            let value;
            if (op === 'before') before = capture(null);
            else if (op === 'after') value = changes();
            else if (op === 'read') value = read(target);
            else if (op === 'screenshotRect') value = screenshotRect(locate(target));
            else if (op === 'stable') value = await stable();
            else if (op === 'point') value = point(locate(target));
            else if (op === 'type') value = type(locate(target), text);
            return {next, value};
        } catch (error) {
            return {next, error: error.message};
        }
    };
}
