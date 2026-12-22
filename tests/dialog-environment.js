if (!HTMLDialogElement.prototype.showModal) {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
}

// UI tests supply their own HTTP responses. Exercise network transitions in live.test.js.
globalThis.WebSocket = class {
  close() { this.onclose(); }
};
