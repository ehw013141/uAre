import MarkdownIt from "markdown-it";

const md = new MarkdownIt({
  html: false,
  linkify: true,
  breaks: true,
});

const defaultFence = md.renderer.rules.fence;

if (defaultFence) {
  md.renderer.rules.fence = (tokens, idx, options, env, self) => {
    const html = defaultFence(tokens, idx, options, env, self);
    return `<div class="md-code">${html}<button type="button" class="code-copy">复制</button></div>`;
  };
}

export function renderMarkdown(text: string): string {
  return md.render(text);
}
