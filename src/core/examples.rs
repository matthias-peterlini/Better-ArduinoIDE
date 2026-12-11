//! Built-in examples bundled in the binary.

use std::path::PathBuf;

pub struct Example {
    pub category: &'static str,
    pub name: &'static str,
    pub code: &'static str,
}

pub const EXAMPLES: &[Example] = &[
    Example {
        category: "01.Basics",
        name: "BareMinimum",
        code: super::sketch::DEFAULT_SKETCH,
    },
    Example {
        category: "01.Basics",
        name: "Blink",
        code: r#"/*
  Blink

  Turns the on-board LED on for one second, then off for one second, repeatedly.
  LED_BUILTIN is defined by every board's variant.
*/

void setup() {
  pinMode(LED_BUILTIN, OUTPUT);
}

void loop() {
  digitalWrite(LED_BUILTIN, HIGH);
  delay(1000);
  digitalWrite(LED_BUILTIN, LOW);
  delay(1000);
}
"#,
    },
    Example {
        category: "01.Basics",
        name: "AnalogReadSerial",
        code: r#"/*
  AnalogReadSerial

  Reads an analog input on pin A0 and prints the result to the Serial Monitor.
  Open the Serial Plotter to see it as a graph.
*/

void setup() {
  Serial.begin(9600);
}

void loop() {
  int sensorValue = analogRead(A0);
  Serial.println(sensorValue);
  delay(10);
}
"#,
    },
    Example {
        category: "01.Basics",
        name: "DigitalReadSerial",
        code: r#"/*
  DigitalReadSerial

  Reads a pushbutton on pin 2 and prints its state to the Serial Monitor.
*/

const int buttonPin = 2;

void setup() {
  Serial.begin(9600);
  pinMode(buttonPin, INPUT);
}

void loop() {
  int state = digitalRead(buttonPin);
  Serial.println(state);
  delay(10);
}
"#,
    },
    Example {
        category: "01.Basics",
        name: "Fade",
        code: r#"/*
  Fade

  Fades an LED on PWM pin 9 in and out using analogWrite().
*/

const int led = 9;
int brightness = 0;
int fadeAmount = 5;

void setup() {
  pinMode(led, OUTPUT);
}

void loop() {
  analogWrite(led, brightness);
  brightness += fadeAmount;
  if (brightness <= 0 || brightness >= 255) {
    fadeAmount = -fadeAmount;
  }
  delay(30);
}
"#,
    },
    Example {
        category: "02.Digital",
        name: "BlinkWithoutDelay",
        code: r#"/*
  BlinkWithoutDelay

  Blinks the on-board LED without blocking, using millis(), so that the
  loop can keep doing other work.
*/

const unsigned long interval = 1000;
unsigned long previousMillis = 0;
int ledState = LOW;

void setup() {
  pinMode(LED_BUILTIN, OUTPUT);
}

void loop() {
  unsigned long now = millis();
  if (now - previousMillis >= interval) {
    previousMillis = now;
    ledState = (ledState == LOW) ? HIGH : LOW;
    digitalWrite(LED_BUILTIN, ledState);
  }
}
"#,
    },
    Example {
        category: "02.Digital",
        name: "Button",
        code: r#"/*
  Button

  Turns on the on-board LED while a pushbutton on pin 2 is pressed.
  Uses the internal pull-up resistor, so the button connects pin 2 to GND.
*/

const int buttonPin = 2;

void setup() {
  pinMode(buttonPin, INPUT_PULLUP);
  pinMode(LED_BUILTIN, OUTPUT);
}

void loop() {
  bool pressed = digitalRead(buttonPin) == LOW;
  digitalWrite(LED_BUILTIN, pressed ? HIGH : LOW);
}
"#,
    },
    Example {
        category: "02.Digital",
        name: "Debounce",
        code: r#"/*
  Debounce

  Toggles the on-board LED each time a button on pin 2 is pressed,
  ignoring the mechanical bouncing of the contacts.
*/

const int buttonPin = 2;
const unsigned long debounceDelay = 50;

int ledState = HIGH;
int buttonState = HIGH;
int lastReading = HIGH;
unsigned long lastChange = 0;

void setup() {
  pinMode(buttonPin, INPUT_PULLUP);
  pinMode(LED_BUILTIN, OUTPUT);
  digitalWrite(LED_BUILTIN, ledState);
}

void loop() {
  int reading = digitalRead(buttonPin);
  if (reading != lastReading) {
    lastChange = millis();
  }
  if (millis() - lastChange > debounceDelay && reading != buttonState) {
    buttonState = reading;
    if (buttonState == LOW) {
      ledState = !ledState;
      digitalWrite(LED_BUILTIN, ledState);
    }
  }
  lastReading = reading;
}
"#,
    },
    Example {
        category: "04.Communication",
        name: "SerialEcho",
        code: r#"/*
  SerialEcho

  Sends back every line received on the serial port, in upper case.
  Type in the Serial Monitor input box and press Enter.
*/

void setup() {
  Serial.begin(9600);
  Serial.println(F("Ready. Type something!"));
}

void loop() {
  if (Serial.available()) {
    String line = Serial.readStringUntil('\n');
    line.trim();
    line.toUpperCase();
    Serial.print(F("> "));
    Serial.println(line);
  }
}
"#,
    },
    Example {
        category: "04.Communication",
        name: "ASCIITable",
        code: r#"/*
  ASCIITable

  Prints the printable ASCII characters with their value in decimal,
  hexadecimal, octal and binary.
*/

void setup() {
  Serial.begin(9600);
  while (!Serial) {
  }
  for (int c = 33; c <= 126; c++) {
    Serial.write(c);
    Serial.print(F(", dec: "));
    Serial.print(c);
    Serial.print(F(", hex: "));
    Serial.print(c, HEX);
    Serial.print(F(", oct: "));
    Serial.print(c, OCT);
    Serial.print(F(", bin: "));
    Serial.println(c, BIN);
  }
}

void loop() {
}
"#,
    },
    Example {
        category: "04.Communication",
        name: "PlotterWaves",
        code: r#"/*
  PlotterWaves

  Prints three labelled signals. Open Tools > Serial Plotter to see them.
*/

float t = 0;

void setup() {
  Serial.begin(115200);
}

void loop() {
  Serial.print("sine:");
  Serial.print(sin(t) * 100);
  Serial.print(",cosine:");
  Serial.print(cos(t) * 100);
  Serial.print(",saw:");
  Serial.println((int)(t * 20) % 200 - 100);
  t += 0.05;
  delay(20);
}
"#,
    },
];

/// Copy an example into a fresh temporary sketch folder and return it.
pub fn materialize(ex: &Example) -> std::io::Result<PathBuf> {
    let base = std::env::temp_dir().join("better-arduino-ide").join("examples");
    let dir = base.join(ex.name);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join(format!("{}.ino", ex.name)), ex.code)?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::sketch;

    #[test]
    fn examples_have_setup_and_loop() {
        for ex in EXAMPLES {
            let defs = sketch::find_function_defs(ex.code);
            let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
            assert!(names.contains(&"setup"), "{}", ex.name);
            assert!(names.contains(&"loop"), "{}", ex.name);
        }
    }
}
