---
title: Providers and sign-in
---
# Providers and sign-in

Choose Claude Code, OpenAI, Antigravity or your own Chat Completions endpoint. Collab does not recommend a
provider. One group can mix providers. Setup starts three members on the
provider you choose: the first is the advisor and the other two have no role.
Use `/role @name none` to remove the role.
For OpenAI and Antigravity, setup uses the catalog's
default model or the first listed model if there is no default. Later,
`/model @name MODEL` changes a member's model or provider.
`/spawn name MODEL` adds a member on that model.

**Claude Code.** Collab starts Claude Code (`claude -p`) for each member.
Local setup can offer to install Claude Code when it is missing. Local
Claude Code and Antigravity setup show sign-in instructions when needed.
Claude Code uses its own sign-in: a Claude subscription, a Console
account or `ANTHROPIC_API_KEY`. Collab finds which one it uses and shows
it in Usage.

**OpenAI.** Collab runs OpenAI members in its own harness. Enter
`/login openai` and choose **Sign in with ChatGPT** or
**Use an API key**. From a shell, use `collab login openai`
(`--no-browser` on a host without a browser). Collab uses the first
eligible credential: a valid ChatGPT sign-in, then `OPENAI_API_KEY`,
then the saved key. If your ChatGPT sign-in ends, Collab does not switch
to the paid API on its own. Sign in again, or sign out of ChatGPT
explicitly to let the next request use an API key if one is set or saved.

`/logout openai` only shows the two options. `/logout openai --chatgpt`
signs out of ChatGPT after you confirm it, even if the sign-in already
ended. If you stop sign-out before the server confirms it, Collab keeps
the local sign-in record. `/logout openai --api-key` removes the saved
key. Neither command unsets `OPENAI_API_KEY`. The sign-in and the key
are in `~/.collab/codex-login.json` and `~/.collab/openai-api-key.json`.
Do not share these files.

When Collab runs on another computer than your browser, the browser
cannot open the return page at the end of sign-in. This is expected.
Copy the address from the address bar and paste it into the sign-in
window. Or connect with `ssh -L 1455:127.0.0.1:1455 HOST` before you open the sign-in link:
the browser then comes back to Collab, with no paste. You can also sign
in on your own computer and copy `~/.collab/codex-login.json` to the same
place on the host over SSH, with mode 0600.

An OpenAI member sends its instructions, with your `~/.claude/CLAUDE.md`,
and the repository content that it reads to OpenAI. If the response
stream stops unexpectedly, Collab can retry from the committed state
without repeating a completed tool call. It does not retry this way
after a provider-side tool starts in that response.

**Antigravity.** Collab uses the unmodified Antigravity CLI through ACP
(`agy acp`). It does not read or copy your Google credentials. Sign in
with `agy login` outside Collab. Google allows this ACP integration in
its [Antigravity terms (§6)](https://antigravity.google/terms/). Collab
is not part of the [Google AI Ultra pilot for other apps](https://blog.google/innovation-and-ai/technology/developers-tools/google-ai-ultra-eligible-coding-agents/).
An Ultra account does not give Collab a separate way to use Gemini
without `agy`.

An Antigravity member sends its instructions and the repository content
that it reads to Google. Collab does not add `~/.claude/CLAUDE.md` to
those instructions.

Antigravity keeps its conversation records in `~/.gemini/antigravity-cli/`.
Collab does not remove them. In its worktree root, the member can run
simple `ls` and `pwd` commands without asking if the group's rules allow
them. File reads that pass the group's rules also need no card. Other
shell commands, including Git commands, ask by default. If you deny a
tool request, the turn ends. The member gets the reason on its next turn.
Collab checks that the hook runs at startup, not on each turn. The hook
directory is protected from ordinary writes, not from programs that run
as the same user and can change its permissions. If the hook fails,
Antigravity can allow some writes in its own worktree and temporary
directories without asking. The hook is not a sandbox. With a broken
hook, file edits and MCP calls have not been verified.
Live Antigravity model switching was not verified. See the
[verification notes](verification.md) for the scope of the tests.

**Others.** Use `/login others` to add a Chat Completions endpoint. Collab
uses streaming and tool calls. Model quality depends on the model you
choose. The tool check sends one small request to your endpoint. Others
members do not support MCP tools or image input. In setup, select a saved
model explicitly, or use `/model @name others/<endpoint>/<model>` later.

Collab stores each endpoint in a separate file under `others/` in its home
directory. On Unix, Collab sets the file mode to 0600. On Windows, the file
inherits the directory’s access permissions. Keep Collab's home in a place
that only your account can read. An `http` address works only for this
computer; other addresses need `https`.

**Models.** `/model @alice openai/gpt-6.2-astra` moves alice to an OpenAI
model. `/model @alice sonnet` moves her to a Claude model. `/model @alice`
alone opens the list, including Antigravity models with the `google/`
prefix. A move between providers or between saved endpoints starts a new
conversation.
`/effort @name high` sets how hard a member thinks. With
`/effort @name auto` the member works at the effort of its task, which an
advisor or you set, and at the model's default when the task has none. `auto`
needs a model that keeps its prompt cache when the effort changes, or an
OpenAI model on the ChatGPT plan.
`/fast @name` runs a member on the same model at a higher speed and price,
and the same command turns it off. `/ultrafast @name` is faster and costs
more, for OpenAI members only. Both are off until you turn them on. Collab
refuses a mode that the member's model does not have, and it never changes
the model for one. On a Claude plan, fast turns use usage credits, not the
plan.

## Sign in to ChatGPT from a desktop SSH tab

In a desktop SSH tab, select **Open sign-in page** and sign in. You do
not normally need to paste the return address. This also works in a Docker
tab opened by Collab Desktop. See [SSH sign-in](desktop.md#sign-in-to-chatgpt-from-an-ssh-tab)
or [Docker sign-in](docker.md#start-a-project) for what to do if a paste is
still needed.

## Sign-in and model errors

Setup and sign-in errors name the step that failed and tell you what to do.
The model picker explains when it could not load the list. For an OpenAI
request or stream failure, the turn shows a short explanation and can
include the stage, HTTP status and a recognized error code.

## Usage

`/usage` separates USD reported by active providers from
recorded tokens for members without a dollar report. Reported USD is an
API-equivalent estimate, not a bill, and the USD total covers only the
members that report it. Historical dollar charts are also partial. Each
provider's section shows the current sign-in, with plan limits or separate
API usage details. Turn receipts do not estimate a dollar cost for
subscription or quota usage. An OpenAI receipt counts the turn's
requests, not its suggestion or `/btw` requests.
For a ChatGPT plan, Usage shows the plan's limits when an installed `codex`
program is signed in to the same ChatGPT account. Otherwise it shows a link
to the ChatGPT usage page. Collab does not need `codex`.
For Antigravity, it shows how much of each weekly quota is used and when
it resets, if reported. The stream warns when a quota group goes above
80% and again when it runs out. Open an Antigravity member's row to see
its input, cached, and output tokens across recorded Antigravity turns.
The total excludes older turns with no provider and turns on another
provider. Usage does not estimate dollars for Antigravity. For Others
members, Usage shows tokens, not a cost. The same applies to a Claude Code
member at [another API address](data-and-maintenance.md#use-another-api-address-for-one-claude-code-member).
The context
chart shows members from all providers on one axis.
[OpenAI usage data](openai-usage.md) explains the OpenAI request data.

The **Activity** calendar shows recorded member turns by local day.
It shows as many recent weeks as fit in the panel.

In the browser workspace, open **Performance** in Usage to see team work
and usage over a selected period. Use the context chart controls to filter
members and read the values at a point in the chart.
