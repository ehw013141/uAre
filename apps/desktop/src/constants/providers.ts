export interface ProviderPreset {
  id: string;
  label: string;
  base_url: string;
  model: string;
  /** 常用推荐模型：动态列表拉取失败时保底，也用于置顶参考。 */
  models: string[];
}

export const providerPresets: ProviderPreset[] = [
  {
    id: "deepseek",
    label: "DeepSeek",
    base_url: "https://api.deepseek.com",
    model: "deepseek-flash",
    models: ["deepseek-flash", "deepseek-chat", "deepseek-reasoner"],
  },
  {
    id: "ark",
    label: "火山方舟",
    base_url: "https://ark.cn-beijing.volces.com/api/v3",
    model: "doubao-seed-1-6-250615",
    models: [
      "doubao-seed-1-6-250615",
      "doubao-seed-1-6-thinking-250715",
      "doubao-seed-1-6-flash-250715",
      "doubao-1-5-pro-32k-250115",
    ],
  },
  {
    id: "siliconflow",
    label: "硅基流动",
    base_url: "https://api.siliconflow.cn/v1",
    model: "deepseek-ai/DeepSeek-V3",
    models: [
      "deepseek-ai/DeepSeek-V3",
      "deepseek-ai/DeepSeek-R1",
      "Qwen/Qwen3-8B",
      "Qwen/Qwen2.5-72B-Instruct",
    ],
  },
  {
    id: "nvidia",
    label: "NVIDIA NIM（GLM 免费）",
    base_url: "https://integrate.api.nvidia.com/v1",
    model: "z-ai/glm-5.3-flash",
    models: [
      "z-ai/glm-5.3-flash",
      "deepseek-ai/deepseek-r1",
      "meta/llama-3.3-70b-instruct",
      "qwen/qwen2.5-coder-32b-instruct",
    ],
  },
  {
    id: "openai",
    label: "OpenAI",
    base_url: "https://api.openai.com/v1",
    model: "gpt-4o-mini",
    models: ["gpt-4o-mini", "gpt-4o", "gpt-4.1-mini", "o4-mini"],
  },
  {
    id: "custom",
    label: "自定义",
    base_url: "",
    model: "",
    models: [],
  },
];
