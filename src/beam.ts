// Iridescent ring that sweeps across the window from (or back into) an element.
// One full-window WebGL canvas, drawn for ~1.2 s, then removed. No-op without WebGL
// or with reduced motion.

const FRAG = `
precision mediump float;
uniform vec2 res;
uniform vec2 origin;
uniform float radius;
uniform float time;
uniform float fade;

// cosine palette: soft pastel rainbow
vec3 pal(float t) {
  return 0.62 + 0.38 * cos(6.28318 * (t + vec3(0.0, 0.33, 0.67)));
}

void main() {
  vec2 p = (gl_FragCoord.xy - origin) / res.y;
  float a = atan(p.y, p.x);
  float wobble = 1.0 + 0.06 * sin(a * 4.0 - time * 3.0) + 0.03 * sin(a * 9.0 + time * 4.5);
  float d = length(p) - radius * wobble;
  float width = d > 0.0 ? 0.05 : 0.16;            // sharp leading edge, long soft tail
  float band = exp(-(d * d) / (width * width));
  float hue = radius * 0.8 + d * 1.6 + 0.12 * sin(a * 3.0 + time * 2.0);
  float alpha = band * fade * 0.85;
  gl_FragColor = vec4(pal(hue) * alpha, alpha);
}`;

const VERT = "attribute vec2 v; void main(){ gl_Position = vec4(v, 0.0, 1.0); }";

function shader(gl: WebGLRenderingContext, type: number, src: string) {
  const s = gl.createShader(type)!;
  gl.shaderSource(s, src);
  gl.compileShader(s);
  return gl.getShaderParameter(s, gl.COMPILE_STATUS) ? s : null;
}

const ease = (t: number) => 1 - Math.pow(1 - t, 3);

/** `out`: expands from the element across the window. `in`: collapses from the edges into it. */
export function beam(el: Element, dir: "out" | "in" = "out", ms = 1200): Promise<void> {
  if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) return Promise.resolve();
  const canvas = document.createElement("canvas");
  const dpr = Math.min(window.devicePixelRatio || 1, 1.5);
  const W = window.innerWidth, H = window.innerHeight;
  canvas.width = Math.round(W * dpr);
  canvas.height = Math.round(H * dpr);
  canvas.className = "beam-canvas";
  const gl = canvas.getContext("webgl", { premultipliedAlpha: true, alpha: true, antialias: false });
  const vs = gl && shader(gl, gl.VERTEX_SHADER, VERT);
  const fs = gl && shader(gl, gl.FRAGMENT_SHADER, FRAG);
  if (!gl || !vs || !fs) return Promise.resolve();
  const prog = gl.createProgram()!;
  gl.attachShader(prog, vs);
  gl.attachShader(prog, fs);
  gl.linkProgram(prog);
  if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) return Promise.resolve();
  gl.useProgram(prog);
  gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]), gl.STATIC_DRAW);
  const loc = gl.getAttribLocation(prog, "v");
  gl.enableVertexAttribArray(loc);
  gl.vertexAttribPointer(loc, 2, gl.FLOAT, false, 0, 0);
  gl.viewport(0, 0, canvas.width, canvas.height);
  gl.enable(gl.BLEND);
  gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);

  const r = el.getBoundingClientRect();
  const ox = r.left + r.width / 2, oy = r.top + r.height / 2;
  gl.uniform2f(gl.getUniformLocation(prog, "res"), canvas.width, canvas.height);
  gl.uniform2f(gl.getUniformLocation(prog, "origin"), ox * dpr, (H - oy) * dpr);
  const uR = gl.getUniformLocation(prog, "radius");
  const uT = gl.getUniformLocation(prog, "time");
  const uF = gl.getUniformLocation(prog, "fade");
  // radius (in screen heights) needed to reach the farthest corner, plus the tail
  const far = Math.max(Math.hypot(ox, oy), Math.hypot(W - ox, oy), Math.hypot(ox, H - oy), Math.hypot(W - ox, H - oy)) / H + 0.3;

  document.body.appendChild(canvas);
  return new Promise((done) => {
    const t0 = performance.now();
    const frame = (now: number) => {
      const t = Math.min(1, (now - t0) / ms);
      const k = dir === "out" ? ease(t) : 1 - ease(t);
      gl.clearColor(0, 0, 0, 0);
      gl.clear(gl.COLOR_BUFFER_BIT);
      gl.uniform1f(uR, 0.02 + k * far);
      gl.uniform1f(uT, (now - t0) / 1000);
      gl.uniform1f(uF, Math.min(1, t * 6) * Math.min(1, (1 - t) * 3));
      gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
      if (t < 1) requestAnimationFrame(frame);
      else {
        canvas.remove();
        gl.getExtension("WEBGL_lose_context")?.loseContext();
        done();
      }
    };
    requestAnimationFrame(frame);
  });
}
