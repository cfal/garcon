---
title: "Đoạn mẫu"
description: "Chèn đoạn mẫu văn bản tái sử dụng, chạy đoạn mẫu script Python và chọn nội dung mà các chat mới tự động nhận được."
---

Dùng một thư viện cho đoạn mẫu văn bản bạn muốn dán và đoạn mẫu script Python bạn muốn agent chạy. Mở **Thao tác khác > Đoạn mẫu**. Tìm trong toàn bộ thư viện hoặc lọc theo **Tất cả**, **Tích hợp sẵn**, **Văn bản**, **Script**, hoặc **Tự động**.

## Tạo một mục {#create-an-entry}

Chọn **Mới > Đoạn mẫu văn bản** hoặc **Mới > Đoạn mẫu script**. Đặt tiêu đề rồi viết văn bản hoặc mã Python. **Nhập** đọc một tệp `.py`, `.md` hoặc `.txt`; **Xuất** tải tệp đó xuống. Hãy xem lại mã đã nhập trước khi lưu.

**Bí danh** là tùy chọn. Đây là tên ngắn dùng với `/s`, `;;` và nút kéo cắt. Mỗi bí danh là duy nhất trong toàn bộ thư viện. Một mục không có bí danh luôn có thể tìm thấy theo tiêu đề. Khi xóa bí danh của một đoạn mẫu script tích hợp, nó vẫn trống sau khi khởi động lại và cập nhật.

Nhấp vào một hàng hoặc **... > Sửa** để chỉnh sửa, và chọn **Xóa** để xóa khỏi thư viện. **Khôi phục đoạn mẫu tích hợp** có thể khôi phục một mục tích hợp đã xóa hoặc hoàn nguyên tiêu đề và mã nguồn đã sửa. Đổi bí danh không dừng các bản cập nhật tích hợp.

## Chèn thủ công {#insert-by-hand}

Nhập `/s alias` với chữ hoa hoặc chữ thường bất kỳ, hoặc mở **Thêm vào tin nhắn** bằng `;;` hay nút kéo cắt. Bí danh phải khớp chính xác; hệ thống không đoán tiêu đề hoặc tiền tố. Nếu không có bí danh phù hợp, bộ chọn sẽ mở với văn bản bạn nhập làm từ khóa tìm kiếm. Tìm kiếm cũng xem cả tiêu đề và mô tả.

Một đoạn mẫu văn bản trở thành văn bản có thể chỉnh sửa trong bản nháp. Hãy xem lại văn bản đã mở rộng trước khi gửi. Một đoạn mẫu script xuất hiện phía trên bản nháp và được thêm vào lựa chọn của chat khi bạn gửi tin nhắn. Các mục không có bí danh được hiển thị theo tiêu đề. Đoạn mẫu script không xuất hiện trong prompt đã lên lịch hoặc Shell; ở đó **Thêm đoạn mẫu** chỉ chèn đoạn mẫu văn bản.

`{{arguments}}` được điền bằng nội dung bạn nhập hoặc giá trị mặc định đã lưu. Những từ sau một bí danh vẫn được giữ nguyên.

## Dùng đoạn mẫu tự động {#use-snippets-automatically}

Bật **Bật tự động trong các chat mới** trong cài đặt của một mục. Chọn nơi áp dụng: tất cả dự án hoặc các thư mục và executor được chọn, cùng bộ lọc agent và thẻ tùy chọn. Các cài đặt này chỉ ảnh hưởng đến việc sử dụng tự động, không ảnh hưởng đến chèn thủ công.

Các chat mới nhận đoạn mẫu tự động theo thứ tự trong thư viện. Mở **Đoạn mẫu tự động** để xem hoặc thay đổi lựa chọn của một chat đang chạy. Thay đổi có hiệu lực với tin nhắn tiếp theo, kể cả tin nhắn xếp hàng và tin nhắn điều khiển. Bản ghi đánh dấu việc gửi là **Đã gửi cho agent**; các hàng trước đó không bị viết lại. Xóa một đoạn mẫu khỏi chat để ngừng gửi trong tương lai mà không xóa nó khỏi thư viện.

Nhấp vào tiêu đề cột để sắp xếp danh sách: mỗi lần bấm đổi chiều và lần thứ ba quay lại thứ tự thư viện. Sắp xếp chỉ thay đổi cách hiển thị, không đổi thứ tự đã lưu cho chat mới; không thể di chuyển thủ công khi đang sắp xếp. **Lần sửa cuối** hiển thị ngày tương đối như "5 ngày trước".

## Biến văn bản {#text-variables}

| Biến | Ý nghĩa |
| --- | --- |
| `{{arguments}}` | Đối số bạn nhập hoặc giá trị mặc định đã lưu |
| `{{project_path}}` | Đường dẫn dự án của chat đích |
| `{{chat_id}}` | ID chat đích |
| `{{current_date}}` | Ngày UTC, `YYYY-MM-DD` |
| `{{current_date_local}}` | Ngày theo múi giờ của bộ điều khiển, `YYYY-MM-DD` |

Khi chèn, văn bản chỉ được mở rộng một lần. Văn bản trông giống biến trong giá trị đối số vẫn được giữ nguyên. `{{current_time}}` không được hỗ trợ. Một prompt đã lên lịch được mở rộng khi chèn và lưu kết quả, không lưu tham chiếu trực tiếp; ID chat và biến ngày vẫn hoạt động cho đến mỗi lần gửi. Đổi phím tắt `;;` trong **Cài đặt > Ứng dụng > Hành vi** nếu nó xung đột với văn bản thường dùng.

## Đoạn mẫu script Python {#python-script-snippets}

Một đoạn mẫu script có thể cung cấp các nhóm chỉ dẫn và hàm khác nhau. Dùng **Nhóm** để kiểm tra trước khi lưu, rồi chọn nhóm phù hợp cho từng chat. Bản thân nhóm không cấp quyền. Xem [hướng dẫn script Python](https://github.com/cfal/garcon/blob/main/docs/garcon-script-preambles.md) và [quy tắc Script](/vi/permissions/#script-rules).

Garcon cung cấp các đoạn mẫu script sau, tắt theo mặc định:

| Đoạn mẫu script | Bí danh | Mục đích |
| --- | --- | --- |
| `All calls` | — | Hiển thị các lệnh gọi được phép cho chat này và các quy tắc Script hiện tại. Luôn chỉ dùng thủ công. |
| `garcon-captain` | `captain` | Tìm kiếm, kiểm tra, sắp xếp và điều phối chat. |
| `garcon-agent` | `agent` | Bắt đầu, tiếp tục và theo dõi các chat độc lập. |
| `garcon-task` | `task` | Ủy quyền và theo dõi các chat con trực tiếp. |
| `garcon-message` | `message` | Gửi tin nhắn giữa các chat. |
| `garcon-schedule` | `schedule` | Lên lịch prompt cho chat hiện tại. |
| `garcon-ticket` | `ticket` | Truy vấn và thay đổi ticket bền vững. |
| `garcon-amp` | `amp` | Tham vấn Oracle, Finder, Librarian và Reporter trong các chat con riêng biệt. |
| `garcon-manager` | `manager` | Dẫn dắt một nhóm các chat con bền vững. |
| `garcon-workflow` | `workflow` | Viết, lưu và bắt đầu quy trình. |
| `garcon-snippets` | `snippets` | Viết, kiểm tra và lưu đoạn mẫu. |

Các mục tích hợp theo phiên bản đã cài đặt. Bí danh tích hợp chỉ xuất hiện khi chưa có mục nào khác sử dụng nó; nếu đã có, mục tích hợp không có bí danh và được tìm theo tiêu đề. Garcon không bao giờ đổi tên mục của người dùng để giải quyết xung đột.

## Giới hạn và an toàn {#limits-and-safety}

Văn bản và đối số đều giới hạn 32.000 ký tự mỗi loại; văn bản tự động kết hợp giới hạn 64.000 ký tự. Thư viện chứa tối đa 200 mục, trong đó tối đa 100 mục tự động. Một chat có thể nhận tối đa 100 mục. Văn bản có dấu phân cách ngữ cảnh tệp được dành riêng có thể được dán, nhưng không thể dùng tự động hoặc gán cho chat.

Hãy xem lại mã Python và tránh đặt bí mật trong văn bản dùng chung. Việc chèn và văn bản tự động không phải là cách thoát ký tự theo shell hoặc kiểm tra an toàn.
