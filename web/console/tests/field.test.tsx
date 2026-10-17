import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { Field } from "../src/components/Field";

afterEach(cleanup);

it("names a control by its label alone and describes it with the hint or error", () => {
  render(
    <>
      <Field label="Disk (GiB)" hint="Empty: the image's size">
        <input />
      </Field>
      <Field label="Name" error="Enter a name.">
        <input />
      </Field>
    </>,
  );
  const disk = screen.getByRole("textbox", { name: "Disk (GiB)", description: "Empty: the image's size" });
  expect(disk.getAttribute("aria-invalid")).toBeNull();
  const name = screen.getByRole("textbox", { name: "Name", description: "Enter a name." });
  expect(name.getAttribute("aria-invalid")).toBe("true");
});
