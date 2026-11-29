type Label<T> = { value?: T };

const read = (item: Label<string>) => item?.value ?? "untitled";
