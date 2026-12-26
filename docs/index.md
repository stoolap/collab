---
title: Your own development team
description: Your coding agents plan, write and review as one working group in your repository. You approve the plan and decide what merges.
layout: default
homepage: true
steps:
  - name: Ask
    text: Write what you want in plain words.
  - name: Plan
    text: A member reads the code and writes a plan.
  - name: You approve
    text: Nothing starts before you say so. Press <b>Approve</b> in the window.
  - name: Members work
    text: Each member works in its own worktree.
  - name: Review
    text: Another member reads the change.
  - name: Merged
    text: The approved work is on your branch.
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
---
{% assign player = site.data.session.frame %}
{% assign source = 'https://github.com/stoolap/collab' %}
{% capture cli %}https://raw.githubusercontent.com/stoolap/collab/v{{ site.collab_version }}/{% endcapture %}
{% capture packages %}{{ source }}/releases/download/v{{ site.collab_version }}{% endcapture %}
<section class="hero{% if player %} with-player{% endif %}" aria-labelledby="intro">
  <div class="hero-copy">
    <h1 id="intro">Your own development team. <em>You decide what merges.</em></h1>
    <p class="intro">Your coding agents plan, write and review as one working group in your repository.</p>
    <div class="how">
      <ol class="steps" aria-label="How a change gets merged">
        {% for step in page.steps %}<li{% if forloop.first %} class="now"{% elsif step.name == 'You approve' %} data-still{% endif %}><span class="step">{{ step.name }}</span><p data-name="{{ step.name }}.">{{ step.text }}</p></li>
        {% endfor %}
      </ol>
      {% if player %}<div class="playback"><button type="button" data-play hidden></button><p role="status"></p></div>{% endif %}
    </div>
    <div class="actions"><a class="button primary" href="#downloads">Install</a><a class="button" href="#documentation">Documentation</a><a class="button" href="{{ source }}">{% include github.html %}</a></div>
  </div>
  {% if player %}<div class="session" data-session-frame="{{ player | relative_url }}">
    <div class="session-loading" role="status" aria-label="Loading the sample session">{% include_relative assets/logo.svg %}</div>
    <p class="player-error" role="status" hidden>The player did not load. <button type="button" data-session-retry>Try again</button></p>
  </div>{% endif %}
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
  <div class="docs-groups">
    {% for group in site.data.documentation %}<div>
      <h3 class="group-label">{{ group.group | escape }}</h3>
      <ul>
        {% for entry in group.pages %}{% assign doc = site.pages | where: 'url', entry.path | first %}
        <li><a href="{{ entry.path | relative_url }}"><strong>{{ doc.title | escape }}</strong>{% if doc.after == site.collab_version %} <small class="docs-release">next release</small>{% endif %}
          {% unless group.titles_only %}<small>{{ entry.description | escape }}</small>{% endunless %}</a>
        </li>{% endfor %}
      </ul>
    </div>{% endfor %}
  </div>
</section>
