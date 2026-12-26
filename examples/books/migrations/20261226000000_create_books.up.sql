-- seiva:module books
-- Written by `seiva schema sync`. Read it before you apply it.

CREATE TABLE "authors" (
    "id" uuid NOT NULL,
    "name" character varying(120) NOT NULL,
    CONSTRAINT "authors_pkey" PRIMARY KEY ("id")
);

CREATE TABLE "books" (
    "id" uuid NOT NULL,
    "author" uuid NOT NULL,
    "title" character varying(200) NOT NULL,
    "copies" integer NOT NULL,
    "available" integer NOT NULL,
    CONSTRAINT "books_pkey" PRIMARY KEY ("id")
);

CREATE TABLE "loans" (
    "id" uuid NOT NULL,
    "book" uuid NOT NULL,
    "reader" character varying(120) NOT NULL,
    "lent_at" timestamp with time zone NOT NULL DEFAULT now(),
    CONSTRAINT "loans_pkey" PRIMARY KEY ("id")
);

ALTER TABLE "authors" ADD CONSTRAINT "authors_name_key" UNIQUE ("name");

ALTER TABLE "books" ADD CONSTRAINT "books_author_title_key" UNIQUE ("author", "title");

ALTER TABLE "books" ADD CONSTRAINT "books_a102fe57_check" CHECK (available >= 0 AND available <= copies);

ALTER TABLE "books" ADD CONSTRAINT "books_author_fkey" FOREIGN KEY ("author") REFERENCES "authors" ("id") ON DELETE RESTRICT;

ALTER TABLE "loans" ADD CONSTRAINT "loans_book_reader_key" UNIQUE ("book", "reader");

ALTER TABLE "loans" ADD CONSTRAINT "loans_book_fkey" FOREIGN KEY ("book") REFERENCES "books" ("id") ON DELETE CASCADE;
