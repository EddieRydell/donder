import { createContext, useContext, type ReactNode } from "react";
import { Field, Problem } from "../kit";

/** The problem a parameter's value breaks, shown on its labelled field. */
const ParamProblemContext = createContext<string | null>(null);

/** Values inside, such as a library curve's points, show `problem`. */
export function ParamProblem({ problem, children }: { problem: string | null; children: ReactNode }) {
  return <ParamProblemContext.Provider value={problem}>{children}</ParamProblemContext.Provider>;
}

/** A curve's or gradient's name over its editor, marked when its points break a rule. */
export function ParamName({ name }: { name: string }) {
  const problem = useContext(ParamProblemContext);
  return <Problem error={problem}><div className="effect-param-name" data-invalid={problem !== null}>{name}</div></Problem>;
}

/** A parameter's labelled field, marked when its value breaks a rule. */
export function ParamField({ label, tip, children }: { label: string; tip: string | undefined; children: ReactNode }) {
  return <Field label={label} tip={tip} error={useContext(ParamProblemContext)}>{children}</Field>;
}
