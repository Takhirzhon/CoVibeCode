import { describe, it, expect } from "vitest";
import { maskSecrets } from "../mask-secrets";

describe("maskSecrets", () => {
  it("masks known token formats and keeps the text around them", () => {
    expect(maskSecrets("ATATT3xFfGF0abcdefgh1234=AB12 check jira")).toBe("ATAT••• check jira");
    expect(maskSecrets("use ghp_abcdefghijklmnop1234 here")).toBe("use ghp_••• here");
    expect(maskSecrets("sk-ant-api03-abcdefgh")).toBe("sk-a•••");
  });

  it("masks every occurrence", () => {
    expect(maskSecrets("AKIAABCDEFGHIJKLMNOP AKIAABCDEFGHIJKLMNOP")).toBe("AKIA••• AKIA•••");
  });

  it("leaves ordinary titles alone", () => {
    for (const title of ["Оптимизация графики боя", "Fix task-list bug", "y97c8ufq", "sk-short"]) {
      expect(maskSecrets(title)).toBe(title);
    }
  });
});
