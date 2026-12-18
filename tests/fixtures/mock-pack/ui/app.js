(function () {
  function invokeTool(name, args) {
    return window.parent.postMessage({ type: "airlock:invoke", name, args }, "*");
  }

  const btn = document.getElementById("echo-btn");
  if (btn) {
    btn.addEventListener("click", () => {
      invokeTool("mock_echo", { message: "hello-airlock" });
    });
  }
})();
