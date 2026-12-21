const heading = document.getElementById("connection-title");
const message = document.getElementById("connection-message");
const project = document.getElementById("project");
const details = document.getElementById("details");
const choices = document.getElementById("choices");
const { invoke } = window.__TAURI_INTERNALS__;

function text(element, value) {
  element.textContent = value;
  element.hidden = !value;
}

function show(view) {
  text(heading, view.title);
  text(message, view.message);
  text(project, view.project);
  details.replaceChildren(...view.details.map(value => {
    const item = document.createElement("li");
    item.textContent = value;
    return item;
  }));
  details.hidden = view.details.length === 0;
  choices.replaceChildren(...view.choices.map(({ code, label }) => {
    const button = document.createElement("button");
    button.type = "button";
    button.dataset.code = code;
    button.textContent = label;
    button.addEventListener("click", async () => {
      for (const choice of choices.children) choice.disabled = true;
      try {
        await invoke("startup_answer", { id: view.id, code });
        show({ title: "", message: "Opening project…", project: view.project, details: [], choices: [] });
      } catch (error) {
        text(message, String(error));
      }
      void poll();
    });
    return button;
  }));
  choices.hidden = view.choices.length === 0;
}

async function poll() {
  try {
    const view = await invoke("startup_view");
    if (view) show(view);
    else setTimeout(poll, 100);
  } catch (error) {
    text(heading, "Collab stopped");
    text(message, String(error));
  }
}

void poll();
