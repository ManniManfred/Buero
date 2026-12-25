-- Private Aufgabenlisten: NULL = gemeinsam, sonst sieht sie nur dieser Benutzer
-- (0 = Hauptanmeldung, daher kein Fremdschlüssel)
ALTER TABLE todo_lists ADD COLUMN private_to INTEGER;
