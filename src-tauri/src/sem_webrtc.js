// O simulador do chat roda script numa moldura sem rede (CSP). O WebRTC passa por fora da CSP, então sai das molduras
// `about:` (as de `srcdoc`, e as vazias): um site aberto numa aba continua com o dele. A tela confere antes de rodar
// (moldura.ts, `semWebRTC`): se este script não alcançar a moldura, o simulador não roda.
if (location.protocol === "about:") {
  delete window.RTCPeerConnection;
  delete window.webkitRTCPeerConnection;
}
