---
title: Collab
homepage: true
chapters:
  - label: Ask
    at: 0
    time: '0:00'
    note: Ask for a change in your own words.
  - label: Plan
    at: 12000
    time: '0:12'
    note: A member proposes what to change and what to leave alone.
  - label: You approve
    at: 31000
    time: '0:31'
    note: Nothing changes in the repository before this click. Send the plan back and the member writes it again.
  - label: Members work
    at: 40000
    time: '0:40'
    note: A member takes the approved task and works in a separate worktree.
  - label: Review
    at: 80000
    time: '1:20'
    note: Another member checks that the saved report is unchanged.
  - label: Merged
    at: 108000
    time: '1:48'
    note: The approved change reaches main.
systems:
  - name: macOS
    id: mac
    package: Collab_VERSION_aarch64.dmg
    note: Apple silicon · signed and notarized
  - name: Linux
    id: linux
    package: collab-desktop-x86_64-unknown-linux-gnu.deb
    note: x64 · Debian package
  - name: Windows
    id: windows
    package: Collab_VERSION_x64-setup.exe
    note: x64 · signed
night:
  - title: Dark mode toggle in Settings
    who: kite
    review: reviewed by reed
    plus: 84
    minus: 6
    note: Adds the control to Settings. Reed confirmed that it changes the theme without a reload.
  - title: Theme follows the system setting
    who: moss
    review: sent back once
    plus: 41
    minus: 12
    note: The review found that a saved choice was overwritten. The revision uses the system setting only when selected.
  - title: Reload test for the saved theme
    who: kite
    review: reviewed by moss
    plus: 57
    minus: 0
    note: Covers an explicit theme and the system setting. The test reloads the page before checking the choice.
  - title: Docs for the new setting
    who: reed
    review: reviewed by kite
    plus: 23
    minus: 2
    note: Explains where to change the theme and when it follows the system.
---
{% assign current = page.chapters[2] %}
{% assign player = site.data.session.module %}
{% assign source = 'https://github.com/stoolap/collab' %}
{% capture cli %}https://raw.githubusercontent.com/stoolap/collab/v{{ site.collab_version }}/{% endcapture %}
{% capture packages %}{{ source }}/releases/download/v{{ site.collab_version }}{% endcapture %}
<section class="hero" aria-labelledby="intro">
  <div class="hero-copy">
    <p class="eyebrow">A sample session</p>
    <h1 id="intro">A team of coding agents. <em>You decide what merges.</em></h1>
    <p class="intro">Collab runs Claude Code and Codex as one group in your repository. A member plans, you approve, members work in their own worktrees, another member reviews.</p>
    <div class="actions"><a class="button primary" href="#downloads">Install</a><a class="button" href="#documentation">Documentation</a><a class="button" href="{{ source }}">Source</a></div>
  </div>
  <div class="window session"{% if player %} data-session-module="{{ player | relative_url }}"{% endif %}>
    <div class="window-bar"><span aria-hidden="true">● ● ●</span> Paper Kite · sample project · <span data-session-duration="108000">1 min 48 s</span></div>
    <div id="site-surface"{% if player %} data-approve="{{ '/assets/session/approve.jsonl' | relative_url }}" data-send-back="{{ '/assets/session/send-back.jsonl' | relative_url }}"{% endif %}>
      <div id="site-still">
        <div class="members"><span>● moss <small>planning</small></span><span>cedar</span><span>reed</span></div>
        <div class="transcript">
          <p class="message" data-sample-request>Keep the report header visible when the preview is empty.</p>
          <div class="plan-card">
            <div class="plan-band"><span>● Plan waits for you</span><span class="plan-actions">
              <span data-session-static>Send back</span> <span data-session-static class="plan-approve">Approve <span aria-hidden="true">⏎</span></span>
              {% if player %}<button type="button" data-session-action="send-back" hidden>Send back</button> <button type="button" data-session-action="approve" class="plan-approve" hidden>Approve <span aria-hidden="true">⏎</span></button>{% endif %}
            </span></div>
            <b data-sample-plan>Keep the preview header</b>
            <ol data-sample-steps><li>Add the header to the empty preview.</li><li>Compare the empty and saved reports.</li><li>Leave the export generator unchanged.</li></ol>
          </div>
        </div>
      </div>
      {% if player %}<div class="session-loading" hidden role="status" aria-label="Loading the sample session">{% include_relative assets/logo.svg %}</div>{% endif %}
    </div>
    <div id="site-playback" class="timeline">
      <ol id="site-chapters" aria-label="Chapters">
        {% for chapter in page.chapters %}<li data-label="{{ chapter.label }}" data-time="{{ chapter.time }}" data-at="{{ chapter.at }}" data-description="{{ chapter.note | escape }}"{% if forloop.index == 3 %} aria-current="step"{% endif %}>
          {% capture label %}<span class="chapter-label">{{ chapter.label }}</span><small>{{ chapter.time }}</small>{% endcapture %}
          <span data-session-static title="{{ chapter.note | escape }}">{{ label }}</span>
          {% if player %}<button type="button" data-session-action="chapter-{{ forloop.index0 }}" aria-label="{{ chapter.label }} · {{ chapter.time }}" hidden>{{ label }}</button>{% endif %}
        </li>{% endfor %}
      </ol>
      <div class="chapter-nav"><output aria-live="polite">You approve · 3 of 6</output><span id="site-chapter-count" aria-hidden="true">3 of 6</span>
        {% if player %}<span id="site-working" hidden aria-hidden="true"></span><div class="chapter-controls">
          <button type="button" data-play data-session-action="play" class="play" hidden>Play</button><button type="button" data-previous data-session-action="previous" aria-label="Previous chapter" hidden>‹</button><button type="button" data-next data-session-action="next" aria-label="Next chapter" hidden>›</button><button type="button" data-reset data-session-action="reset" hidden>Start over</button>
        </div>{% endif %}
      </div>
    </div>
    {% if player %}<p class="player-error" role="status" hidden>The player did not load. <button type="button" data-session-retry>Try again</button></p>{% endif %}
  </div>
  <p class="aside"><b id="site-chapter-time">{{ current.time }} · {{ current.label }}</b><span id="site-description">{{ current.note }}</span></p>
</section>

<section id="downloads" aria-labelledby="start-label">
  <div class="start">
    <div class="system-pick">
      <h2 id="start-label" class="eyebrow">Start now</h2>
      <div class="systems" aria-label="Operating system" role="group">
        {% for system in page.systems %}<label><input type="radio" name="system" value="{{ system.id }}"{% if forloop.first %} checked{% endif %}>{{ system.name }}</label>{% endfor %}
      </div>
    </div>
    <div id="standalone-cli" class="cli">
      <h3 class="eyebrow">Command line</h3>
      <div class="command unix"><code tabindex="0">curl -fsSL {{ cli }}install.sh | sh</code><button type="button" data-copy hidden>Copy</button></div>
      <div class="command windows"><code tabindex="0">irm {{ cli }}install.ps1 | iex</code><button type="button" data-copy hidden>Copy</button></div>
      <div class="command unix"><code>cd your-project &amp;&amp; collab</code><button type="button" data-copy hidden>Copy</button></div>
      <div class="command windows"><code>cd your-project; collab</code><button type="button" data-copy hidden>Copy</button></div>
    </div>
    <div class="desktop">
      <h3 class="eyebrow">Desktop app</h3>
      {% for system in page.systems %}<div class="package {{ system.id }}">
        <a class="button primary" href="{{ packages }}/{{ system.package | replace: 'VERSION', site.collab_version }}">Download for {{ system.name }}</a>
        <p class="note">{{ system.note }} ·&nbsp;{{ site.collab_version }}<br>Includes the <code>collab</code> command.{% if system.id == 'windows' %} <a href="{{ packages }}/Collab_{{ site.collab_version }}_arm64-setup.exe">ARM64</a>{% endif %}</p>
      </div>{% endfor %}
    </div>
  </div>
  <p class="more">Every package and its checksum: <a href="https://github.com/stoolap/collab/releases/latest">the latest release</a>. Requirements and install places: <a href="{{ '/desktop.html#packages-and-updates' | relative_url }}">installation details</a>.</p>
</section>

<section aria-label="The sample session in numbers">
  <div class="facts">
    <div><b data-count="requests">1</b>request, in plain words<small>typed once</small></div>
    <div><b data-count="plans">1</b>plan, approved by you<small>work starts after approval</small></div>
    <div><b data-count="early-merges">0</b>changes on main before review<small>each writer has its own worktree</small></div>
    <div><b data-count="reviews">1</b>review by another member<small>the saved report stays unchanged</small></div>
    <div><b data-count="merges">1</b>merge into main<small>after review</small></div>
  </div>
  <p class="note sample-note">The numbers are from this sample session. {% if player %}<span data-drawn-copy hidden>Collab’s own screen code draws it: it is not a video.</span> {% endif %}The project and what its members say are a sample. <code>/spawn name</code> adds a member while the group runs; <code>/kill @name</code> removes one.</p>
</section>

<section class="away" aria-labelledby="away-title">
  <div>
    <p class="eyebrow">What you come back to</p>
    <h2 id="away-title">Ask once. Come back to work that is <em>reviewed and merged.</em></h2>
    <p class="intro">A Collab group keeps working when you leave. Members work on tasks, review each other’s changes and merge approved work. Requests that need you stay open.</p>
    <p class="aside"><b>See what waits for you</b>This is one night of a sample project. Open a row to read what happened.</p>
  </div>
  <div class="window night">
    <div class="window-bar"><span aria-hidden="true">● ● ●</span> Paper Kite · asked 18:02 · back 09:10</div>
    <h3 class="eyebrow">Waits for you · 2</h3>
    <details class="waiting"><summary>kite wants to run <code>npm publish</code></summary><p>Publishing is outside the rules. The sample group waits for permission; opening this row does not run the command.</p></details>
    <details class="waiting question"><summary>moss asks: keep the old API for one release?</summary><p>The current API is unchanged. Moss needs an answer before changing it.</p></details>
    <h3 class="eyebrow">Done while you were away</h3>
    {% for task in page.night %}<details class="night-task"><summary><span class="task-title">{{ task.title }} <code>{{ task.who }}</code></span><small>{{ task.review }} · <span class="plus">+{{ task.plus }}</span> <span class="minus">−{{ task.minus }}</span></small></summary><p>{{ task.note }}</p></details>{% endfor %}
    <p class="night-total">4 tasks · 4 reviews by another member · 4 merges</p>
  </div>
</section>

<section class="points" aria-label="How Collab works">
  <div><b>You stay in control</b>Approve a plan before work starts. A command outside the rules asks first.</div>
  <div><b>Members check each other</b>Another member reviews the changes before they reach main.</div>
  <div><b>Your repository, your accounts</b>Members run with your own provider sign-ins.</div>
</section>

<section id="documentation" class="documentation" aria-labelledby="docs-title">
  <p class="eyebrow">Documentation</p>
  <h2 id="docs-title">Start, then look things up.</h2>
  <ul class="docs-list">
    <li><a href="{{ '/desktop.html' | relative_url }}">Desktop app</a></li>
    <li><a href="{{ '/docker.html' | relative_url }}">Projects in Docker</a></li>
    <li><a href="{{ '/browser.html' | relative_url }}">Browser workspace</a></li>
    <li><a href="{{ '/screens-and-shells.html' | relative_url }}">Screens and shells</a></li>
    <li><a href="{{ '/commands-and-keys.html' | relative_url }}">Commands and keys</a></li>
    <li><a href="{{ '/providers-and-sign-in.html' | relative_url }}">Providers and sign-in</a></li>
    <li><a href="{{ '/roles-and-plans.html' | relative_url }}">Roles and plans</a></li>
    <li><a href="{{ '/member-tools.html' | relative_url }}">Member tools</a></li>
    <li><a href="{{ '/mcp-servers.html' | relative_url }}">MCP servers</a></li>
    <li><a href="{{ '/repository-trust.html' | relative_url }}">Repository trust</a></li>
    <li><a href="{{ '/data-and-maintenance.html' | relative_url }}">Data and maintenance</a></li>
    <li><a href="{{ '/openai-usage.html' | relative_url }}">OpenAI usage data</a></li>
    <li><a href="{{ '/verification.html' | relative_url }}">Verification notes</a></li>
  </ul>
</section>
