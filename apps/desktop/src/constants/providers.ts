export interface ProviderPreset {
  id: string;
  label: string;
  base_url: string;
  model: string;
}

export const providerPresets: ProviderPreset[] = [
  {
    id: "deepseek",
    label: "DeepSeek",
    base_url: "https://api.deepseek.com",
    model: "deepseek-flash",
  },
  {
    id: "ark",
    label: "火山方舟",
    base_url: "https://ark.cn-beijing.volces.com/api/v3",
    model: "doubao-seed-1-6-250615",
  },
  {
    id: "siliconflow",
    label: "硅基流动",
    base_url: "https://api.siliconflow.cn/v1",
    model: "deepseek-ai/DeepSeek-V3",
  },
  {
    id: "nvidia",
    label: "NVIDIA NIM（GLM 免费）",
    base_url: "https://integrate.api.nvidia.com/v1",
    model: "z-ai/glm-5.3-flash",
  },
  {
    id: "openai",
    label: "OpenAI",
    base_url: "https://api.openai.com/v1",
    model: "gpt-4o-mini",
  },
  {
    id: "custom",
    label: "自定义",
    base_url: "",
    model: "",
  },
];
