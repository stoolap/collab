const TAB_STATES = { waiting: "waiting for you", finished: "task finished", working: "working", notice: "new notification", lost: "disconnected" };

/** @param {TabState} row */
window.collabTabState = ({ dot, failed_members = [] }) => {
  return dot === "failed" ? `failed: ${failed_members.join(", ")}` : dot && TAB_STATES[dot];
};
