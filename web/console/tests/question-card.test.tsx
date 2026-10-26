import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { QuestionCard } from "../src/components/QuestionCard";
import { questionsFrom } from "../src/questions";

afterEach(cleanup);

const sudo = {
  questions: [
    {
      id: "sudo",
      header: "Privilege boundary",
      question: "How should I close the remaining human-sudo boundary?",
      options: [
        { label: "Preserve sudo", description: "Keep the capability; keep the gate blocked." },
        { label: "Remove guest sudo", description: "Fail closed; human sudo stops working.", recommended: true },
      ],
    },
  ],
};

describe("questions from an ask call", () => {
  it("reads the questions the server accepted and refuses any other shape", () => {
    expect(questionsFrom(sudo)?.[0].options).toHaveLength(2);
    expect(questionsFrom({ questions: [] })).toBeNull();
    const one = structuredClone(sudo);
    one.questions[0].options.pop();
    expect(questionsFrom(one), "a question offers 2 to 4 options").toBeNull();
    expect(questionsFrom({ ...sudo, extra: true })).toBeNull();
  });
});

describe("question card", () => {
  const card = (props: Partial<Parameters<typeof QuestionCard>[0]> = {}) => {
    const onAnswer = vi.fn(), onDecline = vi.fn();
    render(<QuestionCard questions={questionsFrom(sudo)!} count={1} busy={false} onAnswer={onAnswer} onDecline={onDecline} {...props} />);
    return { onAnswer, onDecline };
  };

  it("shows the header and question, with the recommended option first and marked", () => {
    card();
    const group = screen.getByRole("group", { name: /How should I close the remaining human-sudo boundary\?/ });
    expect(within(group).getByText("Privilege boundary")).toBeTruthy();
    const options = within(group).getAllByRole("radio");
    expect(options.map(o => o.closest("label")?.querySelector(".question-option-label")?.firstChild?.textContent))
      .toEqual(["Remove guest sudo", "Preserve sudo", "Other…"]);
    expect(within(options[0].closest("label") as HTMLElement).getByText("Recommended")).toBeTruthy();
  });

  it("waits for every answer, then sends the option picked", async () => {
    const user = userEvent.setup();
    const { onAnswer } = card();
    const submit = screen.getByRole("button", { name: "Submit" }) as HTMLButtonElement;
    expect(submit.disabled, "nothing is sent before each question has an answer").toBe(true);
    await user.click(screen.getByRole("radio", { name: /Remove guest sudo/ }));
    expect(submit.disabled).toBe(false);
    await user.click(submit);
    expect(onAnswer).toHaveBeenCalledWith([{ id: "sudo", choices: ["Remove guest sudo"], other: null }]);
  });

  it("takes a typed answer under Other, long pastes included", async () => {
    const user = userEvent.setup();
    const { onAnswer } = card();
    await user.click(screen.getByRole("radio", { name: /Other/ }));
    const submit = screen.getByRole("button", { name: "Submit" }) as HTMLButtonElement;
    expect(submit.disabled, "Other needs text").toBe(true);
    const text = "Remove it, but keep a break-glass account.\nLog every use.";
    await user.type(screen.getByRole("textbox", { name: /Your answer/ }), text);
    await user.click(submit);
    expect(onAnswer).toHaveBeenCalledWith([{ id: "sudo", choices: [], other: text }]);
  });

  it("lets several options and Other answer a multiple-choice question", async () => {
    const user = userEvent.setup();
    const multi = structuredClone(sudo);
    Object.assign(multi.questions[0], { multi: true });
    const { onAnswer } = card({ questions: questionsFrom(multi)! });
    await user.click(screen.getByRole("checkbox", { name: /Remove guest sudo/ }));
    await user.click(screen.getByRole("checkbox", { name: /Preserve sudo/ }));
    await user.click(screen.getByRole("button", { name: "Submit" }));
    expect(onAnswer).toHaveBeenCalledWith([{ id: "sudo", choices: ["Remove guest sudo", "Preserve sudo"], other: null }]);
  });

  it("declines without answering", async () => {
    const user = userEvent.setup();
    const { onAnswer, onDecline } = card();
    await user.click(screen.getByRole("button", { name: "Decline" }));
    expect(onDecline).toHaveBeenCalledOnce();
    expect(onAnswer).not.toHaveBeenCalled();
  });
});
